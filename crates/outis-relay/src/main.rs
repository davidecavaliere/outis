use std::path::PathBuf;

use anyhow::Result;
use clap::Parser;
use libp2p::Multiaddr;
use tracing::info;

#[derive(Parser)]
#[command(about = "Outis relay node")]
struct Args {
    /// Addresses to listen on.
    #[arg(long, default_values = ["/ip4/0.0.0.0/tcp/4001", "/ip4/0.0.0.0/udp/4001/quic-v1", "/ip4/0.0.0.0/tcp/4002/ws"])]
    listen: Vec<Multiaddr>,

    /// Publicly reachable addresses to announce. Without any, every concrete
    /// listen address is announced — right for local development, wrong
    /// behind NAT or inside a container.
    #[arg(long)]
    external: Vec<Multiaddr>,

    /// Where the relay's ed25519 identity lives. Created on first run.
    #[arg(long, default_value = "relay.key")]
    key_file: PathBuf,

    /// Inbox records and mailboxes.
    #[arg(long, default_value = "relay-data")]
    data_dir: PathBuf,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();

    let args = Args::parse();
    let relay = outis_relay::spawn(outis_relay::Config {
        keypair: outis_core::load_or_create_keypair(&args.key_file)?,
        listen: args.listen,
        external: args.external,
        data_dir: args.data_dir,
    })
    .await?;
    for addr in relay.addrs() {
        println!("{addr}");
    }

    tokio::select! {
        result = relay.join() => result,
        _ = tokio::signal::ctrl_c() => {
            info!("shutting down");
            Ok(())
        }
    }
}
