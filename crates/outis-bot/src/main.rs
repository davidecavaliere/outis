//! A dev bot: someone to talk to on a local network.
//!
//! Unlike a real peer it holds its wallet's private key, so it can sign its
//! own delegation unattended. That is exactly what a real client must never
//! do, which is why this is a separate binary and not a peer flag.

use std::str::FromStr;

use alloy_signer::SignerSync;
use alloy_signer_local::PrivateKeySigner;
use anyhow::{Context, Result};
use clap::Parser;
use libp2p::Multiaddr;
use outis_core::{Bytes, Delegation, DelegationRequest, Profile};
use outis_peer::{Config, Event, RelayConfig};
use tracing::{info, warn};

#[derive(Parser)]
#[command(about = "Outis dev bot: echoes every message back to its sender")]
struct Args {
    /// Relay to use; `/p2p/<id>` optional.
    #[arg(long, env = "OUTIS_BOT_RELAY")]
    relay: Multiaddr,

    /// Relay address to publish instead, when the one dialled is internal.
    #[arg(long, env = "OUTIS_BOT_ADVERTISE")]
    advertise: Option<Multiaddr>,

    /// Profile holding the bot's device keys, under $XDG_DATA_HOME/outis.
    #[arg(long, default_value = "bot")]
    profile: String,

    /// The bot wallet's private key, hex. Dev only.
    #[arg(long, env = "OUTIS_BOT_WALLET_KEY", hide_env_values = true)]
    wallet_key: String,

    /// Prefix put before every echoed message.
    #[arg(long, default_value = "echo: ")]
    prefix: String,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let args = Args::parse();
    let wallet = PrivateKeySigner::from_str(args.wallet_key.trim_start_matches("0x"))
        .context("--wallet-key is not a secp256k1 private key")?;
    let profile = Profile::open(&args.profile)?;
    let keypair = profile.keypair()?;
    let secret = profile.encryption_secret()?;
    let delegation = delegation(&profile, &wallet, &keypair, &secret)?;
    info!(address = %wallet.address(), peer_id = %keypair.public().to_peer_id(), "bot");

    let relay = RelayConfig { addr: args.relay, advertise: args.advertise };
    let mut peer = outis_peer::spawn(Config::new(
        keypair,
        secret,
        delegation,
        profile.ratchet_path(),
        [relay],
    ))?;

    loop {
        tokio::select! {
            Some(event) = peer.next_event() => match event {
                Event::Received { id, from, device, text, via, .. } => {
                    info!(%from, ?via, %text, "received");
                    // A bot "reads" at once, so frontends see read receipts.
                    peer.mark_read(from, device, id);
                    peer.send(from, format!("{}{text}", args.prefix));
                }
                Event::Reachable => info!(address = %wallet.address(), "reachable"),
                Event::Undeliverable { to, reason, .. } => warn!(%to, %reason, "echo undeliverable"),
                other => info!(?other, "event"),
            },
            _ = tokio::signal::ctrl_c() => return Ok(()),
        }
    }
}

/// The stored delegation if it still matches this wallet and these keys,
/// otherwise a fresh one signed by the wallet.
fn delegation(
    profile: &Profile,
    wallet: &PrivateKeySigner,
    keypair: &libp2p::identity::Keypair,
    secret: &outis_core::StaticSecret,
) -> Result<Delegation> {
    let peer_id = keypair.public().to_peer_id();
    let encryption_key = x25519_dalek::PublicKey::from(secret).to_bytes();
    if let Some(stored) = profile.delegation()? {
        let current = stored.address() == wallet.address()
            && stored.verify_for(&peer_id).is_ok()
            && stored.encryption_key().ok() == Some(encryption_key);
        if current {
            return Ok(stored);
        }
    }
    let request = DelegationRequest::new(wallet.address(), peer_id, encryption_key);
    let signature = wallet.sign_message_sync(request.message().as_bytes())?;
    let delegation = request.complete(Bytes::from(signature.as_bytes().to_vec()))?;
    profile.save_delegation(&delegation)?;
    Ok(delegation)
}
