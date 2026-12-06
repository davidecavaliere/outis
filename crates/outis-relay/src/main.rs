use std::path::{Path, PathBuf};
use std::time::Duration;

use alloy::primitives::{Address, U256};
use alloy::signers::local::PrivateKeySigner;

use anyhow::Result;
use clap::Parser;
use libp2p::Multiaddr;
use tracing::info;

#[derive(Parser)]
#[command(about = "Outis relay node")]
struct Args {
    /// Addresses to listen on.
    #[arg(long, default_values = ["/ip4/0.0.0.0/tcp/4001", "/ip4/0.0.0.0/udp/4001/quic-v1", "/ip4/0.0.0.0/tcp/4002/ws", "/ip4/0.0.0.0/udp/4003/webrtc-direct"])]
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

    /// Relays to join the directory network through; the rest are learned
    /// from them. `/p2p/<id>` is optional.
    #[arg(long = "peer")]
    peers: Vec<Multiaddr>,

    /// Sonic JSON-RPC endpoint. With it (and --contract) mailboxes are paid:
    /// the relay lists itself in the registry and takes mail only from
    /// senders with credit. Without it, mail is stored for free.
    #[arg(long, env = "OUTIS_CHAIN_RPC", requires = "contract")]
    chain_rpc: Option<String>,

    /// Address of the Outis contract.
    #[arg(long, env = "OUTIS_CONTRACT")]
    contract: Option<Address>,

    /// The operator account that lists the relay and is paid: a hex private
    /// key in this file, created on first run. Fund it for gas.
    #[arg(long, default_value = "operator.key")]
    operator_key_file: PathBuf,

    /// The operator key itself, hex, instead of the file. For containers and
    /// local chains.
    #[arg(long, env = "OUTIS_OPERATOR_KEY", hide_env_values = true)]
    operator_key: Option<PrivateKeySigner>,

    /// Wei per message left in a mailbox.
    #[arg(long, env = "OUTIS_PRICE", default_value_t = U256::ZERO)]
    price: U256,

    /// Seconds between charges.
    #[arg(long, env = "OUTIS_CHARGE_EVERY", default_value_t = 600)]
    charge_every: u64,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let args = Args::parse();
    let chain = match (args.chain_rpc, args.contract) {
        (Some(rpc), Some(contract)) => Some(outis_relay::ChainConfig {
            rpc,
            contract,
            key: match args.operator_key {
                Some(key) => key,
                None => load_or_create_operator(&args.operator_key_file)?,
            },
            price: args.price,
            charge_every: Duration::from_secs(args.charge_every),
        }),
        _ => None,
    };
    let relay = outis_relay::spawn(outis_relay::Config {
        keypair: outis_core::load_or_create_keypair(&args.key_file)?,
        listen: args.listen,
        external: args.external,
        data_dir: args.data_dir,
        peers: args.peers,
        chain,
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

fn load_or_create_operator(path: &Path) -> Result<PrivateKeySigner> {
    let key = match std::fs::read_to_string(path) {
        Ok(hex) => hex.trim().parse()?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let key = PrivateKeySigner::random();
            std::fs::write(path, alloy::hex::encode(key.to_bytes()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
            }
            key
        }
        Err(e) => return Err(e.into()),
    };
    info!(operator = %key.address(), "operator account");
    Ok(key)
}
