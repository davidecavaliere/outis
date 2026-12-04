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

use std::collections::HashMap;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use futures::StreamExt;
use libp2p::identity::Keypair;
use libp2p::multiaddr::Protocol;
use libp2p::request_response::{self, OutboundRequestId, ProtocolSupport};
use libp2p::swarm::{NetworkBehaviour, SwarmEvent};
use libp2p::{
    Multiaddr, PeerId, Swarm, SwarmBuilder, dcutr, identify, noise, ping, relay, tcp, yamux,
};
use outis_core::wire::{
    DIRECT_PROTOCOL, Direct, DirectAck, Letter, Mail, RELAY_PROTOCOL, RelayRequest, RelayResponse,
};
use outis_core::{Address, Delegation, Envelope, InboxRecord, StaticSecret};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tracing::{info, warn};

pub struct Config {
    pub keypair: Keypair,
    pub secret: StaticSecret,
    pub delegation: Delegation,
    /// Home relay, including its /p2p/<peer-id>: reachable through it,
    /// mailbox on it.
    pub relay: Multiaddr,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Reserved on the home relay and its inbox record accepted there:
    /// others can now find this device and leave it mail.
    Reachable,
    Received { from: Address, device: PeerId, text: String, sent_at: u64, via: Via },
    /// Delivered to the device (`Direct`) or accepted by its relay (`Mailbox`).
    Sent { to: Address, device: PeerId, via: Via },
    /// The address has no devices this relay knows of.
    NoDevices { to: Address },
    /// A letter could be delivered neither directly nor to a mailbox.
    Undeliverable { to: Address, device: PeerId, reason: String },
}

/// The frontend's grip on a running peer.
pub struct Handle {
    peer_id: PeerId,
    commands: mpsc::UnboundedSender<(Address, String)>,
    events: mpsc::UnboundedReceiver<Event>,
    task: JoinHandle<()>,
}

impl Handle {
    pub fn peer_id(&self) -> PeerId {
        self.peer_id
    }

    /// Queues a message to every device of `to`. Sent once the peer is
    /// reachable if it is not yet.
    pub fn send(&self, to: Address, text: impl Into<String>) {
        let _ = self.commands.send((to, text.into()));
    }

    pub async fn next_event(&mut self) -> Option<Event> {
        self.events.recv().await
    }

    /// Stops the peer, closing every connection — to the network it has gone
    /// offline.
    pub fn shutdown(self) {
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
    let home = relay_peer(&config.relay)?;

    let mut swarm = build_swarm(config.keypair.clone())?;
    for addr in &config.listen {
        swarm.listen_on(addr.clone())?;
    }
    swarm.dial(config.relay.clone())?;
    info!(peer_id = %me, address = %config.delegation.address(), "identity");

    let (commands_tx, commands) = mpsc::unbounded_channel();
    let (events, events_rx) = mpsc::unbounded_channel();
    let peer = Peer {
        swarm,
        keypair: config.keypair,
        secret: config.secret,
        delegation: config.delegation,
        me,
        home,
        home_addr: config.relay,
        listening_on_relay: false,
        ready: false,
        fetching: false,
        queued: Vec::new(),
        rpc: HashMap::new(),
        outgoing: HashMap::new(),
        events,
    };
    let task = tokio::spawn(peer.event_loop(commands, config.mailbox_poll));
    Ok(Handle { peer_id: me, commands: commands_tx, events: events_rx, task })
}

fn relay_peer(addr: &Multiaddr) -> Result<PeerId> {
    match addr.iter().last() {
        Some(Protocol::P2p(peer)) => Ok(peer),
        _ => bail!("relay address {addr} must end in /p2p/<relay-peer-id>"),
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
    Lookup { address: Address, text: String },
    Deposit { address: Address, device: PeerId },
    Fetch,
    Ack,
}

/// A letter on its way directly to a device, kept until acked so it can fall
/// back to the device's mailbox.
struct Outgoing {
    address: Address,
    device: PeerId,
    envelope: Envelope,
    mailbox: Option<Multiaddr>,
}

struct Peer {
    swarm: Swarm<Behaviour>,
    keypair: Keypair,
    secret: StaticSecret,
    delegation: Delegation,
    me: PeerId,
    home: PeerId,
    home_addr: Multiaddr,
    listening_on_relay: bool,
    ready: bool,
    fetching: bool,
    queued: Vec<(Address, String)>,
    rpc: HashMap<OutboundRequestId, RpcOp>,
    outgoing: HashMap<OutboundRequestId, Outgoing>,
    events: mpsc::UnboundedSender<Event>,
}

impl Peer {
    async fn event_loop(
        mut self,
        mut commands: mpsc::UnboundedReceiver<(Address, String)>,
        mailbox_poll: Duration,
    ) {
        // First tick one period out: `on_reachable` already fetches once.
        let mut poll =
            tokio::time::interval_at(tokio::time::Instant::now() + mailbox_poll, mailbox_poll);
        loop {
            tokio::select! {
                event = self.swarm.select_next_some() => self.on_event(event),
                Some((to, text)) = commands.recv() => self.send(to, text),
                _ = poll.tick(), if self.ready => self.fetch(),
            }
        }
    }

    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }

    fn send(&mut self, address: Address, text: String) {
        if !self.ready {
            self.queued.push((address, text));
            return;
        }
        self.request(self.home, RelayRequest::Lookup(address), RpcOp::Lookup { address, text });
    }

    /// One fetch at a time, and none until the previous batch is acked: two
    /// in flight would both return the same mail and show it twice.
    fn fetch(&mut self) {
        if !self.fetching {
            self.fetching = true;
            self.request(self.home, RelayRequest::Fetch, RpcOp::Fetch);
        }
    }

    fn request(&mut self, relay: PeerId, request: RelayRequest, op: RpcOp) {
        let id = self.swarm.behaviour_mut().rpc.send_request(&relay, request);
        self.rpc.insert(id, op);
    }

    /// Seals a letter to every device of `address` except this one.
    fn deliver(&mut self, address: Address, text: String, records: Vec<InboxRecord>) {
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
            match self.seal_for(&record, device, &text) {
                Ok((envelope, relays)) => {
                    for relay in &relays {
                        let circuit =
                            relay.clone().with(Protocol::P2pCircuit).with(Protocol::P2p(device));
                        self.swarm.add_peer_address(device, circuit);
                    }
                    let id = self
                        .swarm
                        .behaviour_mut()
                        .direct
                        .send_request(&device, Direct { envelope: envelope.clone() });
                    self.outgoing.insert(
                        id,
                        Outgoing { address, device, envelope, mailbox: relays.into_iter().next() },
                    );
                    devices += 1;
                }
                Err(error) => warn!(%device, %error, "cannot seal for device"),
            }
        }
        if devices == 0 {
            self.emit(Event::NoDevices { to: address });
        }
    }

    fn seal_for(
        &self,
        record: &InboxRecord,
        device: PeerId,
        text: &str,
    ) -> Result<(Envelope, Vec<Multiaddr>)> {
        let letter = Letter::write(&self.keypair, self.delegation.clone(), device, text.to_owned())?;
        let envelope = outis_core::seal(&record.delegation.encryption_key()?, &letter.to_bytes()?)?;
        Ok((envelope, record.relays()?))
    }

    /// Falls back to the device's mailbox after a failed direct send.
    fn deposit(&mut self, outgoing: Outgoing) {
        let Outgoing { address, device, envelope, mailbox } = outgoing;
        let relay = match mailbox.as_ref().map(relay_peer) {
            Some(Ok(relay)) => relay,
            Some(Err(error)) => {
                return self.emit(Event::Undeliverable { to: address, device, reason: error.to_string() });
            }
            None => {
                return self.emit(Event::Undeliverable {
                    to: address,
                    device,
                    reason: "unreachable and has no mailbox".into(),
                });
            }
        };
        self.swarm.add_peer_address(relay, mailbox.expect("checked above"));
        self.request(
            relay,
            RelayRequest::Deposit { to: device.to_string(), envelope },
            RpcOp::Deposit { address, device },
        );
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
            SwarmEvent::ConnectionEstablished { peer_id, endpoint, .. } => {
                // The listening side of a circuit sees a bare /p2p/<src>
                // address, so ask the endpoint rather than parse the address.
                let relayed = endpoint.is_relayed();
                info!(%peer_id, addr = %endpoint.get_remote_address(), relayed, "connected");
            }
            SwarmEvent::ConnectionClosed { peer_id, cause, .. } => {
                info!(%peer_id, ?cause, "disconnected");
            }
            SwarmEvent::OutgoingConnectionError { peer_id, error, .. } => {
                info!(?peer_id, %error, "dial failed");
            }

            // Listen on the circuit only after the relay has told us how it
            // sees us: DCUtR needs that observed address to punch through.
            SwarmEvent::Behaviour(BehaviourEvent::Identify(identify::Event::Received {
                peer_id,
                info,
                ..
            })) if peer_id == self.home && !self.listening_on_relay => {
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
                        warn!(peer = %remote_peer_id, %error, "hole punch failed, staying relayed")
                    }
                }
            }

            SwarmEvent::Behaviour(BehaviourEvent::Direct(event)) => self.on_direct(event),
            SwarmEvent::Behaviour(BehaviourEvent::Rpc(event)) => self.on_rpc(event),
            _ => {}
        }
    }

    /// First reservation on the home relay: publish where we receive, drain
    /// whatever arrived while we were away, then send what was queued.
    fn on_reachable(&mut self) {
        let me = self.circuit_addr().with(Protocol::P2p(self.me));
        info!(%me, "reachable");

        match InboxRecord::new(&self.keypair, self.delegation.clone(), std::slice::from_ref(&self.home_addr)) {
            Ok(record) => self.request(self.home, RelayRequest::Publish(record), RpcOp::Publish),
            Err(error) => warn!(%error, "cannot build inbox record"),
        }
        self.fetch();

        self.ready = true;
        for (address, text) in std::mem::take(&mut self.queued) {
            self.send(address, text);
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
                        self.emit(Event::Received {
                            from,
                            device,
                            text: letter.text,
                            sent_at: letter.sent_at,
                            via: Via::Direct,
                        });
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
                match response.by.verify_for(&peer) {
                    Ok(address) if address == outgoing.address => self.emit(Event::Sent {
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
                    Some(RpcOp::Deposit { address, device }) => self.emit(Event::Undeliverable {
                        to: address,
                        device,
                        reason: error.to_string(),
                    }),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn on_rpc_response(&mut self, op: RpcOp, response: RelayResponse) {
        match (op, response) {
            (RpcOp::Deposit { address, device }, RelayResponse::Error(reason)) => {
                self.emit(Event::Undeliverable { to: address, device, reason })
            }
            (_, RelayResponse::Error(error)) => warn!(%error, "relay refused"),
            (RpcOp::Publish, RelayResponse::Ok) => {
                info!("inbox record published");
                self.emit(Event::Reachable);
            }
            (RpcOp::Lookup { address, text }, RelayResponse::Records(records)) => {
                self.deliver(address, text, records)
            }
            (RpcOp::Deposit { address, device }, RelayResponse::Ok) => {
                self.emit(Event::Sent { to: address, device, via: Via::Mailbox })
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
                Ok((from, device, letter)) => self.emit(Event::Received {
                    from,
                    device,
                    text: letter.text,
                    sent_at: letter.sent_at,
                    via: Via::Mailbox,
                }),
                // Unreadable mail is acked too, or it would come back forever.
                Err(error) => warn!(%id, %error, "discarding unreadable mail"),
            }
            done.push(id);
        }
        // Still "fetching" until the ack lands, so the next poll cannot
        // return this batch again.
        self.fetching = true;
        self.request(self.home, RelayRequest::Ack(done), RpcOp::Ack);
    }
}

fn build_swarm(keypair: Keypair) -> Result<Swarm<Behaviour>> {
    Ok(SwarmBuilder::with_existing_identity(keypair)
        .with_tokio()
        .with_tcp(tcp::Config::default().nodelay(true), noise::Config::new, yamux::Config::default)?
        .with_quic()
        .with_dns()?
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
