//! Outis relay.
//!
//! The always-on third party: lets two NATed peers reach each other over a
//! circuit, tells them what their public address looks like (identify +
//! AutoNAT) so DCUtR can punch a direct path, keeps a directory of inbox
//! records so senders can find a wallet's devices, and holds sealed envelopes
//! for devices that are offline.

mod store;

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Result, bail};
use futures::StreamExt;
use libp2p::identity::Keypair;
use libp2p::request_response::{self, ProtocolSupport};
use libp2p::swarm::{NetworkBehaviour, SwarmEvent};
use libp2p::{
    Multiaddr, PeerId, Swarm, SwarmBuilder, autonat, identify, noise, ping, relay, tcp, yamux,
};
use outis_core::wire::{RELAY_PROTOCOL, RelayRequest, RelayResponse};
use tokio::task::JoinHandle;
use tracing::{info, warn};

pub use store::Store;

pub struct Config {
    pub keypair: Keypair,
    pub listen: Vec<Multiaddr>,
    /// Publicly reachable addresses to announce. Empty means announce every
    /// concrete listen address — right for local use, wrong behind NAT.
    pub external: Vec<Multiaddr>,
    pub data_dir: PathBuf,
}

/// A running relay. Dropping it does not stop it; call `shutdown`.
pub struct Relay {
    peer_id: PeerId,
    addrs: Vec<Multiaddr>,
    task: JoinHandle<()>,
}

impl Relay {
    pub fn peer_id(&self) -> PeerId {
        self.peer_id
    }

    /// Listen addresses including `/p2p/<relay>`, ready to hand to a peer.
    pub fn addrs(&self) -> &[Multiaddr] {
        &self.addrs
    }

    pub fn shutdown(self) {
        self.task.abort();
    }

    /// Runs until the task ends (it does not, unless it panics).
    pub async fn join(self) -> Result<()> {
        Ok(self.task.await?)
    }
}

/// Starts a relay and returns once it is listening on every `listen` address.
pub async fn spawn(config: Config) -> Result<Relay> {
    let store = Store::open(&config.data_dir)?;
    info!(records = store.record_count(), data = %config.data_dir.display(), "store open");

    let mut swarm = build_swarm(config.keypair).await?;
    let peer_id = *swarm.local_peer_id();
    for addr in &config.listen {
        swarm.listen_on(addr.clone())?;
    }
    for addr in &config.external {
        swarm.add_external_address(addr.clone());
    }

    let mut node = Node { swarm, store, announce_listen_addrs: config.external.is_empty() };
    let mut addrs = Vec::new();
    while addrs.len() < config.listen.len() {
        match node.swarm.select_next_some().await {
            SwarmEvent::NewListenAddr { address, .. } => {
                addrs.push(address.clone().with_p2p(peer_id).expect("own peer id"));
                node.on_new_listen_addr(address);
            }
            SwarmEvent::ListenerError { error, .. } => bail!("listener failed: {error}"),
            event => node.on_event(event),
        }
    }
    info!(%peer_id, ?addrs, "relay up");

    let task = tokio::spawn(async move {
        loop {
            let event = node.swarm.select_next_some().await;
            node.on_event(event);
        }
    });
    Ok(Relay { peer_id, addrs, task })
}

#[derive(NetworkBehaviour)]
struct Behaviour {
    ping: ping::Behaviour,
    identify: identify::Behaviour,
    autonat: autonat::v2::server::Behaviour,
    relay: relay::Behaviour,
    rpc: request_response::json::Behaviour<RelayRequest, RelayResponse>,
}

struct Node {
    swarm: Swarm<Behaviour>,
    store: Store,
    announce_listen_addrs: bool,
}

impl Node {
    fn on_new_listen_addr(&mut self, address: Multiaddr) {
        info!(%address, "listening");
        // A relay with no confirmed external address hands out reservations
        // with no addresses in them, which clients reject outright.
        if self.announce_listen_addrs {
            self.swarm.add_external_address(address);
        }
    }

    fn on_event(&mut self, event: SwarmEvent<BehaviourEvent>) {
        match event {
            SwarmEvent::NewListenAddr { address, .. } => self.on_new_listen_addr(address),
            SwarmEvent::ConnectionEstablished { peer_id, endpoint, .. } => {
                info!(%peer_id, addr = %endpoint.get_remote_address(), "connected");
            }
            SwarmEvent::ConnectionClosed { peer_id, cause, .. } => {
                info!(%peer_id, ?cause, "disconnected");
            }
            SwarmEvent::Behaviour(BehaviourEvent::Relay(event)) => on_relay_event(event),
            SwarmEvent::Behaviour(BehaviourEvent::Rpc(request_response::Event::Message {
                peer,
                message: request_response::Message::Request { request, channel, .. },
                ..
            })) => {
                let response = on_rpc(&mut self.store, peer, request);
                let _ = self.swarm.behaviour_mut().rpc.send_response(channel, response);
            }
            SwarmEvent::Behaviour(BehaviourEvent::Rpc(request_response::Event::InboundFailure {
                peer,
                error,
                ..
            })) => warn!(%peer, %error, "rpc failed"),
            SwarmEvent::IncomingConnectionError { error, .. } => {
                warn!(%error, "incoming connection failed");
            }
            _ => {}
        }
    }
}

fn on_rpc(store: &mut Store, peer: PeerId, request: RelayRequest) -> RelayResponse {
    let result = match request {
        RelayRequest::Publish(record) => store.publish(record).map(|replaced| {
            info!(%peer, replaced, "inbox record published");
            RelayResponse::Ok
        }),
        RelayRequest::Lookup(address) => {
            let records = store.lookup(address);
            info!(%peer, %address, devices = records.len(), "lookup");
            Ok(RelayResponse::Records(records))
        }
        RelayRequest::Deposit { to, envelope } => {
            to.parse::<PeerId>().map_err(anyhow::Error::from).and_then(|to| {
                let id = store.deposit(&to, &envelope)?;
                info!(from = %peer, %to, %id, bytes = envelope.ciphertext.len(), "deposited");
                Ok(RelayResponse::Ok)
            })
        }
        RelayRequest::Fetch => store.fetch(&peer).map(|mail| {
            info!(%peer, count = mail.len(), "fetch");
            RelayResponse::Mail(mail)
        }),
        RelayRequest::Ack(ids) => store.ack(&peer, &ids).map(|removed| {
            info!(%peer, removed, "acked");
            RelayResponse::Ok
        }),
    };
    result.unwrap_or_else(|error| {
        warn!(%peer, %error, "rpc refused");
        RelayResponse::Error(error.to_string())
    })
}

fn on_relay_event(event: relay::Event) {
    match event {
        relay::Event::ReservationReqAccepted { src_peer_id, renewed } => {
            info!(peer = %src_peer_id, renewed, "reservation accepted");
        }
        relay::Event::ReservationTimedOut { src_peer_id } => {
            info!(peer = %src_peer_id, "reservation expired");
        }
        relay::Event::CircuitReqAccepted { src_peer_id, dst_peer_id } => {
            info!(src = %src_peer_id, dst = %dst_peer_id, "circuit opened");
        }
        relay::Event::CircuitClosed { src_peer_id, dst_peer_id, error } => {
            info!(src = %src_peer_id, dst = %dst_peer_id, ?error, "circuit closed");
        }
        other => info!(?other, "relay"),
    }
}

/// TCP, QUIC and WebSocket. WebSocket is what an HTTP reverse proxy (the
/// local stack's Traefik) can route by host, and what browsers can dial.
async fn build_swarm(keypair: Keypair) -> Result<Swarm<Behaviour>> {
    Ok(SwarmBuilder::with_existing_identity(keypair)
        .with_tokio()
        .with_tcp(tcp::Config::default(), noise::Config::new, yamux::Config::default)?
        .with_quic()
        .with_dns()?
        .with_websocket(noise::Config::new, yamux::Config::default)
        .await?
        .with_behaviour(|keypair| Behaviour {
            ping: ping::Behaviour::default(),
            identify: identify::Behaviour::new(
                identify::Config::new("/outis/0.1.0".into(), keypair.public())
                    .with_hide_listen_addrs(true),
            ),
            autonat: autonat::v2::server::Behaviour::default(),
            relay: relay::Behaviour::new(
                keypair.public().to_peer_id(),
                relay::Config {
                    // Limits copied from microgamma's production relay. The
                    // libp2p defaults (2 min, 128 KiB, 16 circuits) tear down
                    // exactly the long-lived circuits a messenger depends on.
                    max_reservations: 1500,
                    max_circuits: 1500,
                    max_circuit_duration: Duration::from_secs(12 * 60 * 60),
                    max_circuit_bytes: 0,
                    ..Default::default()
                },
            ),
            rpc: request_response::json::Behaviour::new(
                [(RELAY_PROTOCOL, ProtocolSupport::Inbound)],
                request_response::Config::default(),
            ),
        })?
        .with_swarm_config(|c| c.with_idle_connection_timeout(Duration::from_secs(60)))
        .build())
}
