//! Outis peer engine.
//!
//! A machine with its own libp2p and encryption keys, made *someone* by a
//! wallet-signed delegation. It reserves a slot on each of its relays,
//! publishes an inbox record naming them, and drains its mailbox on each
//! whenever it is online.
//!
//! Sending to a wallet address:
//!
//! 1. look the address up on any of its relays (relays share records) → one
//!    inbox record per device;
//! 2. encrypt a signed letter on the double-ratchet session with each device
//!    (starting one from the keys in its record), and seal that to the
//!    device's encryption key;
//! 3. send it directly — over an existing connection, or by dialling through
//!    the device's relay circuit, which DCUtR upgrades to direct;
//! 4. if the device cannot be reached, leave the envelope on this device's own
//!    relay (the first that takes it). That relay keeps it and pushes it to
//!    the device when the device next comes online, wherever it connects.
//!
//! Relays only ever see sealed envelopes, and every message has its own key.
//!
//! Frontends (the CLI today, the TUI and PWA later) drive it through
//! [`Handle`]: commands in, [`Event`]s out.

#[cfg(not(target_arch = "wasm32"))]
mod loopback;
mod rt;

use std::collections::HashMap;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use futures::StreamExt;
use futures::future::AbortHandle;
#[cfg(not(target_arch = "wasm32"))]
use libp2p::core::{muxing::StreamMuxerBox, upgrade};
use libp2p::identity::Keypair;
use libp2p::multiaddr::Protocol;
use libp2p::request_response::{self, OutboundRequestId, ProtocolSupport};
use libp2p::swarm::dial_opts::DialOpts;
use libp2p::swarm::{ConnectionId, NetworkBehaviour, SwarmEvent};
use libp2p::{Multiaddr, PeerId, Swarm, SwarmBuilder, dcutr, identify, noise, ping, relay, yamux};
#[cfg(not(target_arch = "wasm32"))]
use libp2p::{Transport, dns, tcp, websocket};
use outis_core::wire::{
    Body, DIRECT_PROTOCOL, Direct, DirectAck, Letter, Mail, PUSH_PROTOCOL, Push, PushAck,
    RELAY_PROTOCOL, RelayRequest, RelayResponse,
};
use outis_core::{Address, Delegation, Envelope, InboxRecord, Ratchet, RatchetStore, StaticSecret};
use rt::Instant;
use tokio::sync::mpsc;
use tracing::{info, warn};

#[cfg(not(target_arch = "wasm32"))]
use loopback::Loopback;

/// Wait before redialling a relay that dropped or refused us.
const REDIAL_AFTER: Duration = Duration::from_secs(2);

pub struct Config {
    pub keypair: Keypair,
    pub secret: StaticSecret,
    pub delegation: Delegation,
    /// Where the ratchet keeps its sessions. Lost, every conversation starts
    /// over and mail already on its way cannot be read.
    pub ratchet: Box<dyn RatchetStore>,
    /// The relays this device is reachable through and keeps a mailbox on,
    /// in order of preference. One is enough to be online; more keep it
    /// reachable when one goes down.
    pub relays: Vec<RelayConfig>,
    pub listen: Vec<Multiaddr>,
    /// How often an online peer checks its mailboxes. Senders reach an online
    /// peer directly, so this only catches mail deposited while a dial was
    /// failing.
    pub mailbox_poll: Duration,
}

/// One relay to use.
#[derive(Debug, Clone)]
pub struct RelayConfig {
    /// Where to dial it. `/p2p/<relay-id>` is optional; without it the id is
    /// learned from the first connection.
    pub addr: Multiaddr,
    /// The address to publish in the inbox record instead of `addr`, when
    /// the address this peer dials is not one others can reach (a container
    /// dialling the relay by its internal name).
    pub advertise: Option<Multiaddr>,
}

impl From<Multiaddr> for RelayConfig {
    fn from(addr: Multiaddr) -> Self {
        Self { addr, advertise: None }
    }
}

impl Config {
    pub fn new(
        keypair: Keypair,
        secret: StaticSecret,
        delegation: Delegation,
        ratchet: impl Into<Box<dyn RatchetStore>>,
        relays: impl IntoIterator<Item = impl Into<RelayConfig>>,
    ) -> Self {
        Self {
            keypair,
            secret,
            delegation,
            ratchet: ratchet.into(),
            relays: relays.into_iter().map(Into::into).collect(),
            // A browser listens on nothing: it is reached through its relays.
            listen: if cfg!(target_arch = "wasm32") {
                Vec::new()
            } else {
                vec![
                    "/ip4/0.0.0.0/udp/0/quic-v1".parse().expect("valid multiaddr"),
                    "/ip4/0.0.0.0/tcp/0".parse().expect("valid multiaddr"),
                ]
            },
            mailbox_poll: Duration::from_secs(30),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    Direct,
    Mailbox,
}

pub use outis_core::wire::ReceiptKind;

/// A message's id: random, signed into the letter, the same on every
/// device's copy and stable across restarts — sender and recipients name the
/// message by it, and receipts refer to it.
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(transparent)]
pub struct MessageId(pub String);

impl MessageId {
    fn new() -> Self {
        Self(outis_core::wire::new_message_id())
    }
}

impl std::fmt::Display for MessageId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Times are Unix seconds. `at` is this peer's clock when the thing became
/// known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Reserved on a relay and its inbox record accepted there: others can
    /// now find this device and leave it mail. Fires again after every
    /// `Offline`.
    Reachable,
    /// Lost every relay; redialling.
    Offline,
    /// `sent_at` is the sender's clock (signed into the letter), `received_at`
    /// this peer's. A mailbox letter's gap between them is time spent waiting.
    Received {
        id: MessageId,
        from: Address,
        device: PeerId,
        text: String,
        sent_at: u64,
        received_at: u64,
        via: Via,
    },
    /// Delivered to the device (`Direct`, acked by it) or accepted by its
    /// relay (`Mailbox`). One per device of the recipient.
    Sent { id: MessageId, to: Address, device: PeerId, via: Via, at: u64 },
    /// The address has no devices the relays know of.
    NoDevices { id: MessageId, to: Address, at: u64 },
    /// A letter could be delivered neither directly nor to a mailbox.
    Undeliverable { id: MessageId, to: Address, device: PeerId, reason: String, at: u64 },
    /// A recipient device reports on a message this peer sent: it arrived
    /// (for mailbox letters) or its user read it.
    Receipt { id: MessageId, from: Address, device: PeerId, kind: ReceiptKind, at: u64 },
    /// Another device of this wallet sent a message: show it as sent by us.
    /// `device` is the one that sent it. Its delivery outcomes and receipts
    /// go to that device only.
    SentElsewhere {
        id: MessageId,
        to: Address,
        device: PeerId,
        text: String,
        sent_at: u64,
        received_at: u64,
    },
}

/// The frontend's grip on a running peer.
pub struct Handle {
    peer_id: PeerId,
    sender: Sender,
    events: mpsc::UnboundedReceiver<Event>,
}

impl Handle {
    pub fn peer_id(&self) -> PeerId {
        self.peer_id
    }

    /// Queues a message to every device of `to`, sent once the peer is
    /// reachable if it is not yet. Its outcome events carry the returned id.
    pub fn send(&self, to: Address, text: impl Into<String>) -> MessageId {
        self.sender.send(to, text)
    }

    /// Tells the device that sent message `id` that its user has seen it.
    /// Call once, when the message is actually shown.
    pub fn mark_read(&self, from: Address, device: PeerId, id: MessageId) {
        self.sender.mark_read(from, device, id)
    }

    pub async fn next_event(&mut self) -> Option<Event> {
        self.events.recv().await
    }

    /// Splits off the event stream, for frontends that consume events on
    /// another task than the one sending.
    pub fn into_parts(self) -> (Sender, mpsc::UnboundedReceiver<Event>) {
        (self.sender, self.events)
    }

    /// Stops the peer, closing every connection — to the network it has gone
    /// offline.
    pub fn shutdown(self) {
        self.sender.shutdown();
    }
}

/// A letter to send: a message to every device of an address, or a receipt
/// to the one device that sent the message it is about.
#[derive(Debug, Clone)]
struct Outbound {
    id: MessageId,
    to: Address,
    body: Body,
    /// Only this device: receipts.
    only: Option<PeerId>,
}

impl Outbound {
    fn is_silent(&self) -> bool {
        matches!(self.body, Body::Receipt { .. } | Body::Copy { .. })
    }

    fn receipt(to: Address, device: PeerId, of: MessageId, kind: ReceiptKind) -> Self {
        Self {
            id: MessageId::new(),
            to,
            body: Body::Receipt { of: of.0, kind },
            only: Some(device),
        }
    }
}

/// The sending half of a split [`Handle`]. Cheap to clone.
#[derive(Clone)]
pub struct Sender {
    commands: mpsc::UnboundedSender<Outbound>,
    task: AbortHandle,
}

impl Sender {
    pub fn send(&self, to: Address, text: impl Into<String>) -> MessageId {
        let id = MessageId::new();
        let _ = self.commands.send(Outbound {
            id: id.clone(),
            to,
            body: Body::Text(text.into()),
            only: None,
        });
        id
    }

    pub fn mark_read(&self, from: Address, device: PeerId, id: MessageId) {
        let _ = self.commands.send(Outbound::receipt(from, device, id, ReceiptKind::Read));
    }

    pub fn shutdown(&self) {
        self.task.abort();
    }
}

/// Validates the keys against the delegation and starts the peer.
pub fn spawn(config: Config) -> Result<Handle> {
    let me = config.keypair.public().to_peer_id();
    config.delegation.verify_for(&me).context("delegation does not match this device's key")?;
    ensure!(
        config.delegation.encryption_key()?
            == x25519_dalek::PublicKey::from(&config.secret).to_bytes(),
        "delegation names another encryption key: delegate this device again"
    );
    ensure!(!config.relays.is_empty(), "no relay configured");
    let ratchet = Ratchet::load_from(config.ratchet, &config.secret).context("ratchet state")?;

    let mut swarm = build_swarm(config.keypair.clone())?;
    for addr in &config.listen {
        swarm.listen_on(addr.clone())?;
    }
    info!(peer_id = %me, address = %config.delegation.address(), "identity");

    let (commands_tx, commands) = mpsc::unbounded_channel();
    let (events, events_rx) = mpsc::unbounded_channel();
    let mut peer = Peer {
        swarm,
        keypair: config.keypair,
        secret: config.secret,
        ratchet,
        delegation: config.delegation,
        me,
        links: config.relays.into_iter().map(Link::new).collect(),
        reachable: false,
        last_issued: 0,
        queued: Vec::new(),
        rpc: HashMap::new(),
        outgoing: HashMap::new(),
        events,
    };
    for index in 0..peer.links.len() {
        peer.dial(index);
    }
    let task = rt::spawn(peer.event_loop(commands, config.mailbox_poll));
    Ok(Handle { peer_id: me, sender: Sender { commands: commands_tx, task }, events: events_rx })
}

fn now() -> u64 {
    web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}

fn relay_peer(addr: &Multiaddr) -> Option<PeerId> {
    match addr.iter().last() {
        Some(Protocol::P2p(peer)) => Some(peer),
        _ => None,
    }
}

/// `addr` with `/p2p/<peer>` appended unless it already ends in one.
fn with_peer(addr: &Multiaddr, peer: PeerId) -> Multiaddr {
    match relay_peer(addr) {
        Some(_) => addr.clone(),
        None => addr.clone().with(Protocol::P2p(peer)),
    }
}

use behaviour::{Behaviour, BehaviourEvent};

mod behaviour {
    // The derive matches on the events of behaviours that never emit any
    // (`Infallible`), which newer rustc reports as unreachable code. Only a
    // module-level allow reaches the code it generates.
    #![allow(unreachable_code)]

    use super::*;

    #[derive(NetworkBehaviour)]
    pub(super) struct Behaviour {
        pub(super) relay_client: relay::client::Behaviour,
        /// Off in browsers: a page cannot listen, so it cannot punch a hole.
        pub(super) dcutr: libp2p::swarm::behaviour::toggle::Toggle<dcutr::Behaviour>,
        pub(super) identify: identify::Behaviour,
        pub(super) ping: ping::Behaviour,
        pub(super) direct: request_response::json::Behaviour<Direct, DirectAck>,
        pub(super) rpc: request_response::json::Behaviour<RelayRequest, RelayResponse>,
        pub(super) push: request_response::json::Behaviour<Push, PushAck>,
    }
}

/// What an outstanding relay request was for.
enum RpcOp {
    Publish,
    Lookup(Outbound),
    Deposit(Deposit),
    Fetch(PeerId),
    Ack(PeerId),
}

/// A letter on its way directly to a device, kept until acked so it can fall
/// back to the device's mailbox.
struct Outgoing {
    id: MessageId,
    address: Address,
    device: PeerId,
    envelope: Envelope,
    /// This device's own relays still to try, once a direct send failed:
    /// mail waits on the sender's relay.
    mailboxes: Vec<PeerId>,
    /// Receipts and copies report no outcome of their own: nobody is waiting
    /// on them.
    silent: bool,
}

/// A deposit in flight, with the relays still to try if this one refuses.
struct Deposit {
    outgoing: Outgoing,
}

/// One of this device's relays.
struct Link {
    /// Ends in `/p2p/<id>` once `id` is known.
    addr: Multiaddr,
    advertise: Option<Multiaddr>,
    /// From the configured address, or learned from the first connection.
    id: Option<PeerId>,
    /// The dial in progress, to recognise it while `id` is still unknown.
    dial: Option<ConnectionId>,
    redial_at: Option<Instant>,
    listening: bool,
    /// Reserved on: this device is reachable through it, and relay requests
    /// to it may go out.
    reserved: bool,
    /// One fetch per relay at a time, and none until the previous batch is
    /// acked: two in flight would both return the same mail.
    fetching: bool,
}

impl Link {
    fn new(config: RelayConfig) -> Self {
        Self {
            id: relay_peer(&config.addr),
            addr: config.addr,
            advertise: config.advertise,
            dial: None,
            redial_at: None,
            listening: false,
            reserved: false,
            fetching: false,
        }
    }

    /// What the inbox record says about this relay.
    fn published_addr(&self) -> Option<Multiaddr> {
        let id = self.id?;
        Some(with_peer(self.advertise.as_ref().unwrap_or(&self.addr), id))
    }

    fn circuit_addr(&self) -> Multiaddr {
        self.addr.clone().with(Protocol::P2pCircuit)
    }
}

struct Peer {
    swarm: Swarm<Behaviour>,
    keypair: Keypair,
    secret: StaticSecret,
    ratchet: Ratchet,
    delegation: Delegation,
    me: PeerId,
    links: Vec<Link>,
    /// `Reachable` was the last of Reachable/Offline emitted.
    reachable: bool,
    /// Relays keep the newest record per device by `issued_at`; two records
    /// this device issues must never share one.
    last_issued: u64,
    queued: Vec<Outbound>,
    rpc: HashMap<OutboundRequestId, RpcOp>,
    outgoing: HashMap<OutboundRequestId, Outgoing>,
    events: mpsc::UnboundedSender<Event>,
}

impl Peer {
    async fn event_loop(
        mut self,
        mut commands: mpsc::UnboundedReceiver<Outbound>,
        mailbox_poll: Duration,
    ) {
        // First tick one period out: `on_reserved` already fetches once.
        let mut poll = rt::interval_at(Instant::now() + mailbox_poll, mailbox_poll);
        loop {
            let redial = self.links.iter().filter_map(|l| l.redial_at).min();
            tokio::select! {
                event = self.swarm.select_next_some() => self.on_event(event),
                Some(outbound) = commands.recv() => self.send(outbound),
                _ = poll.tick() => self.fetch_all(),
                _ = rt::sleep_until(redial.unwrap_or_else(Instant::now)), if redial.is_some() => {
                    self.redial_due();
                }
            }
        }
    }

    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }

    fn link_of(&self, relay: PeerId) -> Option<usize> {
        self.links.iter().position(|l| l.id == Some(relay))
    }

    /// The relay to ask directory questions: the first one reserved on. With
    /// relays sharing records, any of them answers for every relay.
    fn directory(&self) -> Option<PeerId> {
        self.links.iter().find(|l| l.reserved).and_then(|l| l.id)
    }

    fn dial(&mut self, index: usize) {
        let link = &mut self.links[index];
        let opts = match link.id {
            Some(peer) => DialOpts::peer_id(peer).addresses(vec![link.addr.clone()]).build(),
            None => DialOpts::unknown_peer_id().address(link.addr.clone()).build(),
        };
        link.dial = Some(opts.connection_id());
        if let Err(error) = self.swarm.dial(opts) {
            warn!(%error, "cannot dial relay");
            self.schedule_redial(index);
        }
    }

    fn redial_due(&mut self) {
        let now = Instant::now();
        for index in 0..self.links.len() {
            if self.links[index].redial_at.is_some_and(|at| at <= now) {
                self.links[index].redial_at = None;
                self.dial(index);
            }
        }
    }

    fn schedule_redial(&mut self, index: usize) {
        let link = &mut self.links[index];
        if link.redial_at.is_none() {
            link.redial_at = Some(Instant::now() + REDIAL_AFTER);
        }
    }

    /// A relay is gone: stop using it until it is back. Offline only once
    /// every relay is.
    fn lost(&mut self, index: usize) {
        let link = &mut self.links[index];
        link.reserved = false;
        link.fetching = false;
        link.listening = false;
        self.schedule_redial(index);
        if self.reachable && self.directory().is_none() {
            self.reachable = false;
            self.emit(Event::Offline);
        }
    }

    fn send(&mut self, outbound: Outbound) {
        let Some(relay) = self.directory() else {
            self.queued.push(outbound);
            return;
        };
        // A message to someone else is also copied to this wallet's other
        // devices. (To our own address the fan-out already reaches them.)
        let me = self.delegation.address();
        if let Body::Text(text) = &outbound.body
            && outbound.to != me
        {
            let copy = Outbound {
                id: outbound.id.clone(),
                to: me,
                body: Body::Copy { to: outbound.to, text: text.clone() },
                only: None,
            };
            self.request(relay, RelayRequest::Lookup(me), RpcOp::Lookup(copy));
        }
        self.request(relay, RelayRequest::Lookup(outbound.to), RpcOp::Lookup(outbound));
    }

    fn fetch_all(&mut self) {
        for index in 0..self.links.len() {
            self.fetch(index);
        }
    }

    fn fetch(&mut self, index: usize) {
        let link = &mut self.links[index];
        if let (true, false, Some(relay)) = (link.reserved, link.fetching, link.id) {
            link.fetching = true;
            self.request(relay, RelayRequest::Fetch, RpcOp::Fetch(relay));
        }
    }

    fn request(&mut self, relay: PeerId, request: RelayRequest, op: RpcOp) {
        let id = self.swarm.behaviour_mut().rpc.send_request(&relay, request);
        self.rpc.insert(id, op);
    }

    /// Where this device receives, published to every relay it is reserved
    /// on. Relays pass it on to each other too, but one this device uses may
    /// not be in the same network.
    fn publish(&mut self) {
        let relays: Vec<Multiaddr> = self.links.iter().filter_map(Link::published_addr).collect();
        self.last_issued = outis_core::now_millis().max(self.last_issued + 1);
        let record = match InboxRecord::issued_at(
            &self.keypair,
            self.delegation.clone(),
            &relays,
            self.ratchet.keys(),
            self.last_issued,
        ) {
            Ok(record) => record,
            Err(error) => return warn!(%error, "cannot build inbox record"),
        };
        let reserved: Vec<PeerId> =
            self.links.iter().filter(|l| l.reserved).filter_map(|l| l.id).collect();
        for relay in reserved {
            self.request(relay, RelayRequest::Publish(record.clone()), RpcOp::Publish);
        }
    }

    /// Seals the letter to every device of its address except this one — or
    /// to its one target device, for a receipt.
    fn deliver(&mut self, out: Outbound, records: Vec<InboxRecord>) {
        let (id, address, silent) = (out.id.clone(), out.to, out.is_silent());
        let mut devices = 0;
        for record in records {
            let device = match record.verify() {
                Ok(device) if device == self.me => continue,
                Ok(device) => device,
                Err(error) => {
                    warn!(%error, "skipping invalid inbox record");
                    continue;
                }
            };
            if record.address() != address {
                warn!(%device, "relay returned a record for another address");
                continue;
            }
            if out.only.is_some_and(|only| only != device) {
                continue;
            }
            match self.seal_for(&record, device, &out) {
                Ok((envelope, relays)) => {
                    for relay in &relays {
                        let circuit =
                            relay.clone().with(Protocol::P2pCircuit).with(Protocol::P2p(device));
                        self.swarm.add_peer_address(device, circuit);
                    }
                    let request = self
                        .swarm
                        .behaviour_mut()
                        .direct
                        .send_request(&device, Direct { envelope: envelope.clone() });
                    self.outgoing.insert(
                        request,
                        Outgoing {
                            id: id.clone(),
                            address,
                            device,
                            envelope,
                            mailboxes: Vec::new(),
                            silent,
                        },
                    );
                    devices += 1;
                }
                Err(error) => warn!(%device, %error, "cannot seal for device"),
            }
        }
        if devices == 0 {
            if silent {
                info!(%address, "receipt or copy dropped: no device to take it");
            } else {
                self.emit(Event::NoDevices { id, to: address, at: now() });
            }
        }
    }

    fn seal_for(
        &mut self,
        record: &InboxRecord,
        device: PeerId,
        out: &Outbound,
    ) -> Result<(Envelope, Vec<Multiaddr>)> {
        let letter = Letter::write(
            &self.keypair,
            self.delegation.clone(),
            device,
            out.id.0.clone(),
            out.body.clone(),
            self.ratchet.keys().identity,
        )?;
        let envelope = self.ratchet.seal(
            self.me,
            device,
            &record.delegation.encryption_key()?,
            &record.ratchet,
            &letter.to_bytes()?,
        )?;
        Ok((envelope, record.relays()?))
    }

    /// Leaves the envelope on the first of this device's relays still to
    /// try; that relay pushes it to the device when it comes online. Each
    /// refusal or failure moves on to the next; the last one's reason is
    /// what the sender is told.
    fn deposit(&mut self, mut outgoing: Outgoing, last_error: Option<String>) {
        if outgoing.mailboxes.is_empty() {
            let reason = last_error
                .unwrap_or_else(|| "unreachable, and none of our relays is up".to_owned());
            let Outgoing { id, address, device, silent, .. } = outgoing;
            return self.undeliverable(id, address, device, reason, silent);
        }
        let relay = outgoing.mailboxes.remove(0);
        let request = RelayRequest::Deposit {
            to: outgoing.device.to_string(),
            envelope: outgoing.envelope.clone(),
        };
        self.request(relay, request, RpcOp::Deposit(Deposit { outgoing }));
    }

    fn undeliverable(
        &self,
        id: MessageId,
        to: Address,
        device: PeerId,
        reason: String,
        silent: bool,
    ) {
        if silent {
            info!(%to, %device, %reason, "receipt or copy undeliverable");
        } else {
            self.emit(Event::Undeliverable { id, to, device, reason, at: now() });
        }
    }

    /// An authenticated letter: a message to show, or a receipt about one we
    /// sent. A message that waited in the mailbox is answered with a
    /// `Delivered` receipt — its sender only knows the relay took it.
    fn on_letter(&mut self, from: Address, device: PeerId, letter: Letter, via: Via) {
        let id = MessageId(letter.id);
        match letter.body {
            Body::Text(text) => {
                if via == Via::Mailbox {
                    self.send(Outbound::receipt(from, device, id.clone(), ReceiptKind::Delivered));
                }
                self.emit(Event::Received {
                    id,
                    from,
                    device,
                    text,
                    sent_at: letter.sent_at,
                    received_at: now(),
                    via,
                });
            }
            Body::Receipt { of, kind } => {
                self.emit(Event::Receipt { id: MessageId(of), from, device, kind, at: now() })
            }
            // Only our own wallet may tell us what "we" sent.
            Body::Copy { to, text } if from == self.delegation.address() => {
                self.emit(Event::SentElsewhere {
                    id,
                    to,
                    device,
                    text,
                    sent_at: letter.sent_at,
                    received_at: now(),
                })
            }
            Body::Copy { .. } => warn!(%from, %device, "rejected a copy from another wallet"),
        }
    }

    /// Opens and authenticates a sealed letter addressed to this device.
    fn read(&mut self, envelope: &Envelope) -> Result<(Address, PeerId, Letter)> {
        Letter::open(&mut self.ratchet, &self.secret, &self.me, envelope)
    }

    fn on_event(&mut self, event: SwarmEvent<BehaviourEvent>) {
        match event {
            SwarmEvent::ConnectionEstablished { peer_id, endpoint, connection_id, .. } => {
                if let Some(link) =
                    self.links.iter_mut().find(|l| l.id.is_none() && l.dial == Some(connection_id))
                {
                    info!(relay = %peer_id, "learned relay id");
                    link.id = Some(peer_id);
                    link.addr = with_peer(&link.addr, peer_id);
                }
                // The listening side of a circuit sees a bare /p2p/<src>
                // address, so ask the endpoint rather than parse the address.
                let relayed = endpoint.is_relayed();
                info!(%peer_id, addr = %endpoint.get_remote_address(), relayed, "connected");
            }
            SwarmEvent::ConnectionClosed { peer_id, cause, num_established, .. } => {
                info!(%peer_id, ?cause, "disconnected");
                if num_established == 0
                    && let Some(index) = self.link_of(peer_id)
                {
                    warn!(relay = %peer_id, "lost relay");
                    self.lost(index);
                }
            }
            SwarmEvent::OutgoingConnectionError { connection_id, peer_id, error } => {
                info!(?peer_id, %error, "dial failed");
                if let Some(index) = self.links.iter().position(|l| l.dial == Some(connection_id)) {
                    self.lost(index);
                }
            }

            // Listen on a relay's circuit only after it has told us how it
            // sees us: DCUtR needs that observed address to punch through.
            SwarmEvent::Behaviour(BehaviourEvent::Identify(identify::Event::Received {
                peer_id,
                info,
                ..
            })) => {
                let Some(index) = self.link_of(peer_id) else { return };
                if self.links[index].listening {
                    return;
                }
                info!(relay = %peer_id, observed = %info.observed_addr, "relay sees us at");
                self.swarm.add_external_address(info.observed_addr);
                if let Err(error) = self.swarm.listen_on(self.links[index].circuit_addr()) {
                    warn!(%error, "cannot listen on relay circuit");
                    return;
                }
                self.links[index].listening = true;
            }

            SwarmEvent::Behaviour(BehaviourEvent::RelayClient(
                relay::client::Event::ReservationReqAccepted {
                    relay_peer_id, renewal: false, ..
                },
            )) => {
                if let Some(index) = self.link_of(relay_peer_id) {
                    self.on_reserved(index);
                }
            }

            SwarmEvent::Behaviour(BehaviourEvent::Dcutr(dcutr::Event {
                remote_peer_id,
                result,
            })) => match result {
                Ok(_) => info!(peer = %remote_peer_id, "hole punched: now direct"),
                Err(error) => {
                    info!(peer = %remote_peer_id, %error, "hole punch failed, staying relayed")
                }
            },

            SwarmEvent::Behaviour(BehaviourEvent::Direct(event)) => self.on_direct(event),
            SwarmEvent::Behaviour(BehaviourEvent::Rpc(event)) => self.on_rpc(event),
            SwarmEvent::Behaviour(BehaviourEvent::Push(event)) => self.on_push(event),
            _ => {}
        }
    }

    /// Reserved on a relay: publish where we receive, drain whatever arrived
    /// there while we were away, then send what was queued.
    fn on_reserved(&mut self, index: usize) {
        let me = self.links[index].circuit_addr().with(Protocol::P2p(self.me));
        info!(%me, "reserved on relay");
        self.links[index].reserved = true;
        self.publish();
        self.fetch(index);
        for outbound in std::mem::take(&mut self.queued) {
            self.send(outbound);
        }
    }

    fn on_direct(&mut self, event: request_response::Event<Direct, DirectAck>) {
        use request_response::{Event as Rr, Message};
        match event {
            Rr::Message { peer, message: Message::Request { request, channel, .. }, .. } => {
                match self.read(&request.envelope) {
                    // Directly, the sender must also be who Noise authenticated.
                    Ok((from, device, letter)) if device == peer => {
                        let ack = DirectAck { by: self.delegation.clone() };
                        let _ = self.swarm.behaviour_mut().direct.send_response(channel, ack);
                        self.on_letter(from, device, letter, Via::Direct);
                    }
                    Ok((_, device, _)) => {
                        warn!(%peer, %device, "letter signed by another device than the sender")
                    }
                    // Dropping the channel fails the sender's request.
                    Err(error) => warn!(%peer, %error, "rejected letter"),
                }
            }
            Rr::Message { peer, message: Message::Response { request_id, response }, .. } => {
                let Some(outgoing) = self.outgoing.remove(&request_id) else { return };
                if outgoing.silent {
                    return;
                }
                match response.by.verify_for(&peer) {
                    Ok(address) if address == outgoing.address => self.emit(Event::Sent {
                        id: outgoing.id,
                        at: now(),
                        to: address,
                        device: peer,
                        via: Via::Direct,
                    }),
                    Ok(address) => warn!(%peer, %address, "acked by a device of another address"),
                    Err(error) => warn!(%peer, %error, "acked by a peer with a bad delegation"),
                }
            }
            Rr::OutboundFailure { peer, request_id, error, .. } => {
                if let Some(mut outgoing) = self.outgoing.remove(&request_id) {
                    info!(device = %peer, %error, "not reachable directly: leaving it on our relay");
                    outgoing.mailboxes =
                        self.links.iter().filter(|l| l.reserved).filter_map(|l| l.id).collect();
                    self.deposit(outgoing, None);
                }
            }
            Rr::InboundFailure { peer, error, .. } => {
                warn!(%peer, %error, "inbound letter failed");
            }
            Rr::ResponseSent { .. } => {}
        }
    }

    fn on_rpc(&mut self, event: request_response::Event<RelayRequest, RelayResponse>) {
        use request_response::{Event as Rr, Message};
        match event {
            Rr::Message { message: Message::Response { request_id, response }, .. } => {
                let Some(op) = self.rpc.remove(&request_id) else { return };
                if let RpcOp::Fetch(relay) | RpcOp::Ack(relay) = op {
                    self.done_fetching(relay);
                }
                self.on_rpc_response(op, response);
            }
            Rr::OutboundFailure { peer, request_id, error, .. } => {
                warn!(relay = %peer, %error, "relay request failed");
                match self.rpc.remove(&request_id) {
                    Some(RpcOp::Fetch(relay) | RpcOp::Ack(relay)) => self.done_fetching(relay),
                    Some(RpcOp::Deposit(Deposit { outgoing })) => {
                        self.deposit(outgoing, Some(error.to_string()))
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn done_fetching(&mut self, relay: PeerId) {
        if let Some(index) = self.link_of(relay) {
            self.links[index].fetching = false;
        }
    }

    fn on_rpc_response(&mut self, op: RpcOp, response: RelayResponse) {
        match (op, response) {
            (RpcOp::Deposit(Deposit { outgoing }), RelayResponse::Error(reason)) => {
                self.deposit(outgoing, Some(reason))
            }
            (_, RelayResponse::Error(error)) => warn!(%error, "relay refused"),
            (RpcOp::Publish, RelayResponse::Ok) => {
                info!("inbox record published");
                if !self.reachable {
                    self.reachable = true;
                    self.emit(Event::Reachable);
                }
            }
            (RpcOp::Lookup(outbound), RelayResponse::Records(records)) => {
                self.deliver(outbound, records)
            }
            (RpcOp::Deposit(Deposit { outgoing }), RelayResponse::Ok) => {
                let Outgoing { id, address, device, silent, .. } = outgoing;
                if !silent {
                    self.emit(Event::Sent { id, to: address, device, via: Via::Mailbox, at: now() })
                }
            }
            (RpcOp::Fetch(relay), RelayResponse::Mail(mail)) => self.on_mail(relay, mail),
            (RpcOp::Ack(_), RelayResponse::Ok) => {}
            (_, other) => warn!(?other, "unexpected relay response"),
        }
    }

    /// Mail a relay held for us, pushed when we came online. Anyone may
    /// push: every letter is sealed, signed and ratcheted, so a forged or
    /// replayed one is dropped like any other.
    fn on_push(&mut self, event: request_response::Event<Push, PushAck>) {
        use request_response::{Event as Rr, Message};
        if let Rr::Message { message: Message::Request { request, channel, .. }, .. } = event {
            let ids = self.read_mail(request.mail);
            let _ = self.swarm.behaviour_mut().push.send_response(channel, PushAck { ids });
        }
    }

    /// Reads held mail; returns the ids to ack.
    fn read_mail(&mut self, mail: Vec<Mail>) -> Vec<String> {
        let mut done = Vec::with_capacity(mail.len());
        for Mail { id, envelope } in mail {
            match self.read(&envelope) {
                Ok((from, device, letter)) => self.on_letter(from, device, letter, Via::Mailbox),
                // Unreadable mail is acked too, or it would come back forever.
                Err(error) => warn!(%id, %error, "discarding unreadable mail"),
            }
            done.push(id);
        }
        done
    }

    fn on_mail(&mut self, relay: PeerId, mail: Vec<Mail>) {
        if mail.is_empty() {
            return;
        }
        let done = self.read_mail(mail);
        // Still "fetching" until the ack lands, so the next poll cannot
        // return this batch again.
        if let Some(index) = self.link_of(relay) {
            self.links[index].fetching = true;
        }
        self.request(relay, RelayRequest::Ack(done), RpcOp::Ack(relay));
    }
}

/// QUIC, TCP and WebSocket, the last two over a resolver that knows
/// `*.localhost` is loopback.
#[cfg(not(target_arch = "wasm32"))]
fn build_swarm(keypair: Keypair) -> Result<Swarm<Behaviour>> {
    let tcp = || -> std::io::Result<_> {
        Ok(Loopback(dns::tokio::Transport::system(tcp::tokio::Transport::new(
            tcp::Config::default().nodelay(true),
        ))?))
    };

    Ok(SwarmBuilder::with_existing_identity(keypair)
        .with_tokio()
        .with_quic()
        // WebSocket before plain TCP, and the order matters: the DNS layer
        // accepts any /dns4 address and only fails after resolving it, so a
        // TCP transport tried first swallows /dns4/…/ws and WebSocket never
        // gets a turn.
        .with_other_transport(|key| -> Result<_, Box<dyn std::error::Error + Send + Sync>> {
            Ok(websocket::Config::new(tcp()?)
                .upgrade(upgrade::Version::V1Lazy)
                .authenticate(noise::Config::new(key)?)
                .multiplex(yamux::Config::default())
                .map(|(peer, muxer), _| (peer, StreamMuxerBox::new(muxer))))
        })?
        .with_other_transport(|key| -> Result<_, Box<dyn std::error::Error + Send + Sync>> {
            Ok(tcp()?
                .upgrade(upgrade::Version::V1Lazy)
                .authenticate(noise::Config::new(key)?)
                .multiplex(yamux::Config::default())
                .map(|(peer, muxer), _| (peer, StreamMuxerBox::new(muxer))))
        })?
        .with_relay_client(noise::Config::new, yamux::Config::default)?
        .with_behaviour(behaviour)?
        .with_swarm_config(|c| c.with_idle_connection_timeout(Duration::from_secs(60)))
        .build())
}

/// In a browser: WebRTC-direct to relays (no domain or certificate needed,
/// the hash is in the address), and circuits through them to everyone else.
#[cfg(target_arch = "wasm32")]
fn build_swarm(keypair: Keypair) -> Result<Swarm<Behaviour>> {
    Ok(SwarmBuilder::with_existing_identity(keypair)
        .with_wasm_bindgen()
        .with_other_transport(|key| {
            libp2p::webrtc_websys::Transport::new(libp2p::webrtc_websys::Config::new(key))
        })?
        .with_relay_client(noise::Config::new, yamux::Config::default)?
        .with_behaviour(behaviour)?
        .with_swarm_config(|c| c.with_idle_connection_timeout(Duration::from_secs(60)))
        .build())
}

fn behaviour(keypair: &Keypair, relay_client: relay::client::Behaviour) -> Behaviour {
    Behaviour {
        relay_client,
        dcutr: (!cfg!(target_arch = "wasm32"))
            .then(|| dcutr::Behaviour::new(keypair.public().to_peer_id()))
            .into(),
        identify: identify::Behaviour::new(identify::Config::new(
            "/outis/0.1.0".into(),
            keypair.public(),
        )),
        ping: ping::Behaviour::default(),
        direct: request_response::json::Behaviour::new(
            [(DIRECT_PROTOCOL, ProtocolSupport::Full)],
            request_response::Config::default(),
        ),
        rpc: request_response::json::Behaviour::new(
            [(RELAY_PROTOCOL, ProtocolSupport::Outbound)],
            request_response::Config::default(),
        ),
        push: request_response::json::Behaviour::new(
            [(PUSH_PROTOCOL, ProtocolSupport::Inbound)],
            request_response::Config::default(),
        ),
    }
}
