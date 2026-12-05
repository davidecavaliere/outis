//! Outis peer engine.
//!
//! A machine with its own libp2p and encryption keys, made *someone* by a
//! wallet-signed delegation. It reserves a slot on its home relay, publishes
//! an inbox record there, and drains its mailbox whenever it is online.
//!
//! Sending to a wallet address:
//!
//! 1. look the address up on the home relay → one inbox record per device;
//! 2. seal a signed letter to each device's encryption key;
//! 3. send it directly — over an existing connection, or by dialling through
//!    the device's relay circuit, which DCUtR upgrades to direct;
//! 4. if the device cannot be reached, deposit the envelope in its mailbox on
//!    the relay its record names. It reads it when it is next online.
//!
//! Relays only ever see sealed envelopes. Sealing is per message with no
//! forward secrecy yet; the double ratchet comes later.
//!
//! Frontends (the CLI today, the TUI and PWA later) drive it through
//! [`Handle`]: commands in, [`Event`]s out.

mod loopback;

use std::collections::HashMap;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use futures::StreamExt;
use libp2p::core::muxing::StreamMuxerBox;
use libp2p::core::upgrade;
use libp2p::identity::Keypair;
use libp2p::multiaddr::Protocol;
use libp2p::request_response::{self, OutboundRequestId, ProtocolSupport};
use libp2p::swarm::dial_opts::DialOpts;
use libp2p::swarm::{ConnectionId, NetworkBehaviour, SwarmEvent};
use libp2p::{
    Multiaddr, PeerId, Swarm, SwarmBuilder, Transport, dcutr, dns, identify, noise, ping, relay,
    tcp, websocket, yamux,
};
use outis_core::wire::{
    Body, DIRECT_PROTOCOL, Direct, DirectAck, Letter, Mail, RELAY_PROTOCOL, RelayRequest,
    RelayResponse,
};
use outis_core::{Address, Delegation, Envelope, InboxRecord, StaticSecret};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::{info, warn};

use loopback::Loopback;

/// Wait before redialling a home relay that dropped or refused us.
const REDIAL_AFTER: Duration = Duration::from_secs(2);

pub struct Config {
    pub keypair: Keypair,
    pub secret: StaticSecret,
    pub delegation: Delegation,
    /// Home relay: reachable through it, mailbox on it. `/p2p/<relay-id>` is
    /// optional; without it the id is learned from the first connection.
    pub relay: Multiaddr,
    /// Relay addresses to publish in the inbox record, when the address this
    /// peer dials is not the one others can reach (a container dialling the
    /// relay by its internal name). Empty means publish `relay`.
    pub advertise: Vec<Multiaddr>,
    pub listen: Vec<Multiaddr>,
    /// How often an online peer checks its mailbox. Senders reach an online
    /// peer directly, so this only catches mail deposited while a dial was
    /// failing.
    pub mailbox_poll: Duration,
}

impl Config {
    pub fn new(keypair: Keypair, secret: StaticSecret, delegation: Delegation, relay: Multiaddr) -> Self {
        Self {
            keypair,
            secret,
            delegation,
            relay,
            advertise: Vec::new(),
            listen: vec![
                "/ip4/0.0.0.0/udp/0/quic-v1".parse().expect("valid multiaddr"),
                "/ip4/0.0.0.0/tcp/0".parse().expect("valid multiaddr"),
            ],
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
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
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
    /// Reserved on the home relay and its inbox record accepted there:
    /// others can now find this device and leave it mail. Fires again after
    /// every reconnect.
    Reachable,
    /// Lost the home relay; redialling.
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
    /// The address has no devices this relay knows of.
    NoDevices { id: MessageId, to: Address, at: u64 },
    /// A letter could be delivered neither directly nor to a mailbox.
    Undeliverable { id: MessageId, to: Address, device: PeerId, reason: String, at: u64 },
    /// A recipient device reports on a message this peer sent: it arrived
    /// (for mailbox letters) or its user read it.
    Receipt { id: MessageId, from: Address, device: PeerId, kind: ReceiptKind, at: u64 },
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
    fn is_receipt(&self) -> bool {
        matches!(self.body, Body::Receipt { .. })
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
    task: std::sync::Arc<JoinHandle<()>>,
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
    config
        .delegation
        .verify_for(&me)
        .context("delegation does not match this device's key")?;
    ensure!(
        config.delegation.encryption_key()?
            == x25519_dalek::PublicKey::from(&config.secret).to_bytes(),
        "delegation names another encryption key: delegate this device again"
    );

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
        delegation: config.delegation,
        me,
        home: relay_peer(&config.relay),
        home_addr: config.relay,
        advertise: config.advertise,
        relay_dial: None,
        redial_at: None,
        listening_on_relay: false,
        ready: false,
        fetching: false,
        queued: Vec::new(),
        rpc: HashMap::new(),
        outgoing: HashMap::new(),
        events,
    };
    peer.dial_home();
    let task = tokio::spawn(peer.event_loop(commands, config.mailbox_poll));
    Ok(Handle {
        peer_id: me,
        sender: Sender {
            commands: commands_tx,

            task: std::sync::Arc::new(task),
        },
        events: events_rx,
    })
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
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

#[derive(NetworkBehaviour)]
struct Behaviour {
    relay_client: relay::client::Behaviour,
    dcutr: dcutr::Behaviour,
    identify: identify::Behaviour,
    ping: ping::Behaviour,
    direct: request_response::json::Behaviour<Direct, DirectAck>,
    rpc: request_response::json::Behaviour<RelayRequest, RelayResponse>,
}

/// What an outstanding relay request was for.
enum RpcOp {
    Publish,
    Lookup(Outbound),
    Deposit { id: MessageId, address: Address, device: PeerId, receipt: bool },
    Fetch,
    Ack,
}

/// A letter on its way directly to a device, kept until acked so it can fall
/// back to the device's mailbox.
struct Outgoing {
    id: MessageId,
    address: Address,
    device: PeerId,
    envelope: Envelope,
    mailbox: Option<Multiaddr>,
    /// Receipts report no outcome of their own: nobody is waiting on them.
    receipt: bool,
}

struct Peer {
    swarm: Swarm<Behaviour>,
    keypair: Keypair,
    secret: StaticSecret,
    delegation: Delegation,
    me: PeerId,
    /// The home relay's id: from the configured address, or learned from the
    /// first connection to it.
    home: Option<PeerId>,
    /// Ends in `/p2p/<home>` once `home` is known.
    home_addr: Multiaddr,
    advertise: Vec<Multiaddr>,
    /// The dial to the home relay while its id is still unknown.
    relay_dial: Option<ConnectionId>,
    redial_at: Option<Instant>,
    listening_on_relay: bool,
    /// Reachable: `home` is known and reserved on. Gates every relay request.
    ready: bool,
    fetching: bool,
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
        // First tick one period out: `on_reachable` already fetches once.
        let mut poll = tokio::time::interval_at(Instant::now() + mailbox_poll, mailbox_poll);
        loop {
            let redial = self.redial_at;
            tokio::select! {
                event = self.swarm.select_next_some() => self.on_event(event),
                Some(outbound) = commands.recv() => self.send(outbound),
                _ = poll.tick(), if self.ready => self.fetch(),
                _ = tokio::time::sleep_until(redial.unwrap_or_else(Instant::now)), if redial.is_some() => {
                    self.redial_at = None;
                    self.dial_home();
                }
            }
        }
    }

    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }

    /// The home relay's id. Only called once `ready`, which implies it.
    fn home(&self) -> PeerId {
        self.home.expect("ready implies a known home relay")
    }

    fn dial_home(&mut self) {
        let opts = match self.home {
            Some(peer) => DialOpts::peer_id(peer).addresses(vec![self.home_addr.clone()]).build(),
            None => DialOpts::unknown_peer_id().address(self.home_addr.clone()).build(),
        };
        self.relay_dial = Some(opts.connection_id());
        if let Err(error) = self.swarm.dial(opts) {
            warn!(%error, "cannot dial home relay");
            self.schedule_redial();
        }
    }

    fn schedule_redial(&mut self) {
        if self.redial_at.is_none() {
            self.redial_at = Some(Instant::now() + REDIAL_AFTER);
        }
    }

    /// The home relay is gone: stop using it until it is back.
    fn lost_home(&mut self) {
        if self.ready {
            self.emit(Event::Offline);
        }
        self.ready = false;
        self.fetching = false;
        self.listening_on_relay = false;
        self.schedule_redial();
    }

    fn send(&mut self, outbound: Outbound) {
        if !self.ready {
            self.queued.push(outbound);
            return;
        }
        self.request(self.home(), RelayRequest::Lookup(outbound.to), RpcOp::Lookup(outbound));
    }

    /// One fetch at a time, and none until the previous batch is acked: two
    /// in flight would both return the same mail and show it twice.
    fn fetch(&mut self) {
        if self.ready && !self.fetching {
            self.fetching = true;
            self.request(self.home(), RelayRequest::Fetch, RpcOp::Fetch);
        }
    }

    fn request(&mut self, relay: PeerId, request: RelayRequest, op: RpcOp) {
        let id = self.swarm.behaviour_mut().rpc.send_request(&relay, request);
        self.rpc.insert(id, op);
    }

    /// Seals the letter to every device of its address except this one — or
    /// to its one target device, for a receipt.
    fn deliver(&mut self, out: Outbound, records: Vec<InboxRecord>) {
        let (id, address, receipt) = (out.id.clone(), out.to, out.is_receipt());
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
                            mailbox: relays.into_iter().next(),
                            receipt,
                        },
                    );
                    devices += 1;
                }
                Err(error) => warn!(%device, %error, "cannot seal for device"),
            }
        }
        if devices == 0 {
            if receipt {
                info!(%address, "receipt dropped: its device is not known here");
            } else {
                self.emit(Event::NoDevices { id, to: address, at: now() });
            }
        }
    }

    fn seal_for(
        &self,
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
        )?;
        let envelope = outis_core::seal(&record.delegation.encryption_key()?, &letter.to_bytes()?)?;
        Ok((envelope, record.relays()?))
    }

    /// Falls back to the device's mailbox after a failed direct send.
    fn deposit(&mut self, outgoing: Outgoing) {
        let Outgoing { id, address, device, envelope, mailbox, receipt } = outgoing;
        let Some((relay, relay_addr)) = mailbox.and_then(|a| Some((relay_peer(&a)?, a))) else {
            let reason = "unreachable and its record names no mailbox relay".to_owned();
            return self.undeliverable(id, address, device, reason, receipt);
        };
        self.swarm.add_peer_address(relay, relay_addr);
        self.request(
            relay,
            RelayRequest::Deposit { to: device.to_string(), envelope },
            RpcOp::Deposit { id, address, device, receipt },
        );
    }

    fn undeliverable(&self, id: MessageId, to: Address, device: PeerId, reason: String, receipt: bool) {
        if receipt {
            info!(%to, %device, %reason, "receipt undeliverable");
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
        }
    }

    /// Opens and authenticates a sealed letter addressed to this device.
    fn read(&self, envelope: &Envelope) -> Result<(Address, PeerId, Letter)> {
        let letter = Letter::from_bytes(&outis_core::open(&self.secret, envelope)?)?;
        let (address, device) = letter.verify_for(&self.me)?;
        Ok((address, device, letter))
    }

    fn circuit_addr(&self) -> Multiaddr {
        self.home_addr.clone().with(Protocol::P2pCircuit)
    }

    fn on_event(&mut self, event: SwarmEvent<BehaviourEvent>) {
        match event {
            SwarmEvent::ConnectionEstablished { peer_id, endpoint, connection_id, .. } => {
                if self.home.is_none() && Some(connection_id) == self.relay_dial {
                    info!(relay = %peer_id, "learned home relay id");
                    self.home = Some(peer_id);
                    self.home_addr = with_peer(&self.home_addr, peer_id);
                }
                // The listening side of a circuit sees a bare /p2p/<src>
                // address, so ask the endpoint rather than parse the address.
                let relayed = endpoint.is_relayed();
                info!(%peer_id, addr = %endpoint.get_remote_address(), relayed, "connected");
            }
            SwarmEvent::ConnectionClosed { peer_id, cause, num_established, .. } => {
                info!(%peer_id, ?cause, "disconnected");
                if Some(peer_id) == self.home && num_established == 0 {
                    warn!("lost home relay");
                    self.lost_home();
                }
            }
            SwarmEvent::OutgoingConnectionError { connection_id, peer_id, error } => {
                info!(?peer_id, %error, "dial failed");
                if Some(connection_id) == self.relay_dial {
                    self.lost_home();
                }
            }

            // Listen on the circuit only after the relay has told us how it
            // sees us: DCUtR needs that observed address to punch through.
            SwarmEvent::Behaviour(BehaviourEvent::Identify(identify::Event::Received {
                peer_id,
                info,
                ..
            })) if Some(peer_id) == self.home && !self.listening_on_relay => {
                info!(observed = %info.observed_addr, "relay sees us at");
                self.swarm.add_external_address(info.observed_addr);
                if let Err(error) = self.swarm.listen_on(self.circuit_addr()) {
                    warn!(%error, "cannot listen on relay circuit");
                    return;
                }
                self.listening_on_relay = true;
            }

            SwarmEvent::Behaviour(BehaviourEvent::RelayClient(
                relay::client::Event::ReservationReqAccepted { renewal: false, .. },
            )) => self.on_reachable(),

            SwarmEvent::Behaviour(BehaviourEvent::Dcutr(dcutr::Event { remote_peer_id, result })) => {
                match result {
                    Ok(_) => info!(peer = %remote_peer_id, "hole punched: now direct"),
                    Err(error) => {
                        info!(peer = %remote_peer_id, %error, "hole punch failed, staying relayed")
                    }
                }
            }

            SwarmEvent::Behaviour(BehaviourEvent::Direct(event)) => self.on_direct(event),
            SwarmEvent::Behaviour(BehaviourEvent::Rpc(event)) => self.on_rpc(event),
            _ => {}
        }
    }

    /// Reserved on the home relay: publish where we receive, drain whatever
    /// arrived while we were away, then send what was queued.
    fn on_reachable(&mut self) {
        let home = self.home();
        let me = self.circuit_addr().with(Protocol::P2p(self.me));
        info!(%me, "reserved on home relay");

        let relays: Vec<Multiaddr> = if self.advertise.is_empty() {
            vec![self.home_addr.clone()]
        } else {
            self.advertise.iter().map(|a| with_peer(a, home)).collect()
        };
        match InboxRecord::new(&self.keypair, self.delegation.clone(), &relays) {
            Ok(record) => self.request(home, RelayRequest::Publish(record), RpcOp::Publish),
            Err(error) => warn!(%error, "cannot build inbox record"),
        }

        self.ready = true;
        self.fetch();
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
                if outgoing.receipt {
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
                if let Some(outgoing) = self.outgoing.remove(&request_id) {
                    info!(device = %peer, %error, "not reachable directly: using its mailbox");
                    self.deposit(outgoing);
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
                if matches!(op, RpcOp::Fetch | RpcOp::Ack) {
                    self.fetching = false;
                }
                self.on_rpc_response(op, response);
            }
            Rr::OutboundFailure { peer, request_id, error, .. } => {
                warn!(relay = %peer, %error, "relay request failed");
                match self.rpc.remove(&request_id) {
                    Some(RpcOp::Fetch | RpcOp::Ack) => self.fetching = false,
                    Some(RpcOp::Deposit { id, address, device, receipt }) => {
                        self.undeliverable(id, address, device, error.to_string(), receipt)
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn on_rpc_response(&mut self, op: RpcOp, response: RelayResponse) {
        match (op, response) {
            (RpcOp::Deposit { id, address, device, receipt }, RelayResponse::Error(reason)) => {
                self.undeliverable(id, address, device, reason, receipt)
            }
            (_, RelayResponse::Error(error)) => warn!(%error, "relay refused"),
            (RpcOp::Publish, RelayResponse::Ok) => {
                info!("inbox record published");
                self.emit(Event::Reachable);
            }
            (RpcOp::Lookup(outbound), RelayResponse::Records(records)) => {
                self.deliver(outbound, records)
            }
            (RpcOp::Deposit { receipt: true, .. }, RelayResponse::Ok) => {}
            (RpcOp::Deposit { id, address, device, .. }, RelayResponse::Ok) => {
                self.emit(Event::Sent { id, to: address, device, via: Via::Mailbox, at: now() })
            }
            (RpcOp::Fetch, RelayResponse::Mail(mail)) => self.on_mail(mail),
            (RpcOp::Ack, RelayResponse::Ok) => {}
            (_, other) => warn!(?other, "unexpected relay response"),
        }
    }

    fn on_mail(&mut self, mail: Vec<Mail>) {
        if mail.is_empty() {
            return;
        }
        let mut done = Vec::with_capacity(mail.len());
        for Mail { id, envelope } in mail {
            match self.read(&envelope) {
                Ok((from, device, letter)) => self.on_letter(from, device, letter, Via::Mailbox),
                // Unreadable mail is acked too, or it would come back forever.
                Err(error) => warn!(%id, %error, "discarding unreadable mail"),
            }
            done.push(id);
        }
        // Still "fetching" until the ack lands, so the next poll cannot
        // return this batch again.
        self.fetching = true;
        self.request(self.home(), RelayRequest::Ack(done), RpcOp::Ack);
    }
}

/// QUIC, TCP and WebSocket, the last two over a resolver that knows
/// `*.localhost` is loopback.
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
        .with_behaviour(|keypair, relay_client| Behaviour {
            relay_client,
            dcutr: dcutr::Behaviour::new(keypair.public().to_peer_id()),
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
        })?
        .with_swarm_config(|c| c.with_idle_connection_timeout(Duration::from_secs(60)))
        .build())
}
