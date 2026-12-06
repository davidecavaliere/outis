//! `outis`: the terminal client.
//!
//! One UI thread runs OpenTUI; the peer engine runs on a small Tokio runtime
//! beside it. Engine events cross to the UI thread through the app's proxy,
//! commands go back through the engine's `Sender`. Nothing polls.

mod model;
mod store;
mod ui;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::Parser;
use libp2p::Multiaddr;
use opentui::app::ProxyError;
use opentui::prelude::*;
use outis_core::{Delegation, Profile, StaticSecret};
use outis_peer::Config;

use crate::model::{Model, Seen};
use crate::store::Store;
use crate::ui::chat::Chat;
use crate::ui::onboarding::{self, Device};

/// The first public relay.
const DEFAULT_RELAY: &str =
    "/ip4/51.170.244.223/tcp/4001/p2p/12D3KooWJ6jdqVzEaWMxYH9uxyvPw5z54SNHi2skVYTK898KmWxJ";

#[derive(Parser)]
#[command(name = "outis", about = "Outis: a messenger addressed by wallet, delivered peer to peer")]
struct Cli {
    /// Local profile: this device's keys, delegation, contacts and history,
    /// under $XDG_DATA_HOME/outis/<profile>.
    #[arg(long, default_value = "default")]
    profile: String,

    /// A relay: reachable through it, mailbox on it. `/p2p/<id>` optional.
    /// Repeat for several; the first is preferred. OUTIS_RELAY takes a
    /// comma-separated list. Without any, relays come from the registry, and
    /// the public relay when the registry has none.
    #[arg(long, env = "OUTIS_RELAY", value_delimiter = ',')]
    relay: Vec<Multiaddr>,

    /// Sonic JSON-RPC endpoint for the relay registry. Testnet for now.
    #[arg(long, env = "OUTIS_CHAIN_RPC", default_value = outis_chain::SONIC_TESTNET_RPC)]
    chain_rpc: String,

    /// The Outis contract: relays are read from its registry. The testnet
    /// deployment by default.
    #[arg(long, env = "OUTIS_CONTRACT", default_value = outis_chain::TESTNET_CONTRACT)]
    contract: Option<outis_chain::Address>,
}

/// Most relays taken from the registry.
const REGISTRY_RELAYS: usize = 3;

/// The relays to use: given ones, else the registry's, else the public relay.
fn relays(cli: &Cli, runtime: &tokio::runtime::Runtime) -> Vec<Multiaddr> {
    if !cli.relay.is_empty() {
        return cli.relay.clone();
    }
    if let Some(contract) = cli.contract {
        let listed = outis_chain::Chain::read(&cli.chain_rpc, contract).map(|chain| {
            runtime.block_on(async {
                tokio::time::timeout(Duration::from_secs(10), chain.relays()).await
            })
        });
        match listed {
            Ok(Ok(Ok(listings))) if !listings.is_empty() => {
                return listings
                    .iter()
                    .take(REGISTRY_RELAYS)
                    .flat_map(|l| l.dial_addrs())
                    .collect();
            }
            Ok(Ok(Ok(_))) => tracing::warn!("registry lists no relay; using the public one"),
            Ok(Ok(Err(error))) | Err(error) => {
                tracing::warn!(%error, "registry unreadable; using the public relay")
            }
            Ok(Err(_)) => tracing::warn!("registry timed out; using the public relay"),
        }
    }
    vec![DEFAULT_RELAY.parse().expect("valid default relay")]
}

/// An engine event on its way to the UI thread.
struct PeerEvent(outis_peer::Event);

fn main() -> Result<()> {
    let cli = Cli::parse();
    let profile = Rc::new(Profile::open(&cli.profile)?);
    init_logging(&profile)?;
    let keypair = profile.keypair()?;
    let secret = profile.encryption_secret()?;
    let delegation = profile.delegation()?;

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .context("starting the network runtime")?;

    let app = App::new(ui::app_options())?;

    let start = {
        let profile = profile.clone();
        let relay = relays(&cli, &runtime);
        let runtime = runtime.handle().clone();
        let keypair = keypair.clone();
        let secret = secret.clone();
        move |app: &App, delegation: Delegation| -> Result<()> {
            start_chat(
                app,
                &runtime,
                &profile,
                keypair.clone(),
                secret.clone(),
                delegation,
                relay.clone(),
            )
        }
    };

    match delegation {
        Some(delegation) => start(&app, delegation)?,
        None => {
            let device = Device {
                profile: profile.clone(),
                peer_id: keypair.public().to_peer_id(),
                encryption_key: x25519_dalek::PublicKey::from(&secret).to_bytes(),
            };
            onboarding::mount(
                &app,
                device,
                Rc::new(move |cx: &mut Cx<'_>, delegation| {
                    let app = cx.app().clone();
                    app.root().clear();
                    start(&app, delegation)
                }),
            )?;
        }
    }

    let result = app.run();
    runtime.shutdown_timeout(Duration::from_millis(250));
    Ok(result?)
}

/// Starts the engine for this delegation and shows the chat screen fed by it.
fn start_chat(
    app: &App,
    runtime: &tokio::runtime::Handle,
    profile: &Profile,
    keypair: libp2p::identity::Keypair,
    secret: StaticSecret,
    delegation: Delegation,
    relays: Vec<Multiaddr>,
) -> Result<()> {
    let me = delegation.address();
    let label = match relays.len() {
        1 => ui::relay_label(&relays[0]),
        n => format!("{} +{}", ui::relay_label(&relays[0]), n - 1),
    };
    let peer = {
        let _runtime = runtime.enter();
        outis_peer::spawn(Config::new(keypair, secret, delegation, profile.ratchet_path(), relays))?
    };
    let (sender, mut events) = peer.into_parts();

    let model = Rc::new(RefCell::new(Model::load(me, Store::new(profile.dir())?)?));
    let send = {
        let sender = sender.clone();
        Rc::new(move |to, text| sender.send(to, text))
    };
    let receipt = Rc::new(move |seen: Seen| sender.mark_read(seen.from, seen.device, seen.id));
    let chat = Chat::mount(app, model.clone(), send, receipt, label);
    app.on_message(move |_cx, PeerEvent(event): &PeerEvent| {
        let changes = model.borrow_mut().on_event(event.clone());
        chat.apply(changes);
    });

    // The bridge: engine events to the UI thread, in order. The proxy's queue
    // is bounded; a full queue means the UI is behind, so wait for it rather
    // than drop an event.
    let proxy = app.proxy();
    runtime.spawn(async move {
        while let Some(event) = events.recv().await {
            loop {
                match proxy.send(PeerEvent(event.clone())) {
                    Ok(()) => break,
                    Err(ProxyError::Full) => tokio::time::sleep(Duration::from_millis(10)).await,
                    Err(ProxyError::Closed) => return,
                }
            }
        }
    });
    Ok(())
}

/// The engine logs through `tracing`; on a full-screen UI that goes to a file
/// in the profile, `outis.log`. `RUST_LOG` filters as usual.
fn init_logging(profile: &Profile) -> Result<()> {
    let path = profile.dir().join("outis.log");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(Mutex::new(file))
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    Ok(())
}
