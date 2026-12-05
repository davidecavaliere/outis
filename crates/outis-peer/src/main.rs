use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use libp2p::Multiaddr;
use outis_core::{Address, Bytes, DelegationRequest, Profile};
use outis_peer::{Config, Event, Via};
use tokio::io::{AsyncBufReadExt, BufReader};
use tracing::{info, warn};

#[derive(Parser)]
#[command(about = "Outis peer")]
struct Cli {
    /// Local profile: one device's keys and delegation, under
    /// $XDG_DATA_HOME/outis/<profile>.
    #[arg(long, global = true, default_value = "default")]
    profile: String,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Bind this device to a wallet address.
    ///
    /// With --address, prints the message to sign with `personal_sign`
    /// (MetaMask, `cast wallet sign`, any EIP-191 wallet). With --signature,
    /// verifies the signature against that message and stores the delegation.
    Delegate {
        #[arg(long, conflicts_with = "signature", required_unless_present = "signature")]
        address: Option<Address>,
        #[arg(long)]
        signature: Option<Bytes>,
    },

    /// Show this device's PeerId and the address it acts for.
    Whoami,

    /// Connect to the relays and exchange messages.
    ///
    /// Type `<0x-address> <text>` on stdin to send.
    Run {
        /// A relay to use, `/p2p/<peer-id>` optional. Repeat for several.
        #[arg(long, required = true)]
        relay: Vec<Multiaddr>,

        /// Send one message once the relay is up: <0x-address>=<text>.
        #[arg(long, value_parser = parse_send)]
        send: Vec<(Address, String)>,
    },
}

fn parse_send(s: &str) -> Result<(Address, String), String> {
    let (to, text) = s.split_once('=').ok_or("expected <0x-address>=<text>")?;
    Ok((to.parse().map_err(|e| format!("{e}"))?, text.to_owned()))
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let cli = Cli::parse();
    let profile = Profile::open(&cli.profile)?;
    let keypair = profile.keypair()?;
    let secret = profile.encryption_secret()?;
    let peer_id = keypair.public().to_peer_id();

    match cli.command {
        Command::Delegate { address: Some(address), .. } => {
            let encryption_key = x25519_dalek::PublicKey::from(&secret).to_bytes();
            let request = DelegationRequest::new(address, peer_id, encryption_key);
            profile.save_pending_request(&request)?;
            print!("{}", request.message());
            Ok(())
        }
        Command::Delegate { signature: Some(signature), .. } => {
            let request = profile
                .pending_request()?
                .context("no pending delegation: run `delegate --address <0x…>` first")?;
            let delegation = request.complete(signature)?;
            profile.save_delegation(&delegation)?;
            println!("{peer_id} now acts for {}", delegation.address());
            Ok(())
        }
        Command::Delegate { .. } => unreachable!("clap requires --address or --signature"),
        Command::Whoami => {
            match profile.delegation()? {
                Some(d) => println!("{peer_id} acts for {}", d.address()),
                None => println!("{peer_id} (no delegation)"),
            }
            Ok(())
        }
        Command::Run { relay, send } => {
            let delegation = profile.delegation()?.with_context(|| {
                format!("profile {:?} has no delegation: run `delegate` first", cli.profile)
            })?;
            let mut peer = outis_peer::spawn(Config::new(
                keypair,
                secret,
                delegation,
                profile.ratchet_path(),
                relay,
            ))?;
            for (to, text) in send {
                peer.send(to, text);
            }

            let mut stdin = BufReader::new(tokio::io::stdin()).lines();
            let mut stdin_open = true;
            loop {
                tokio::select! {
                    Some(event) = peer.next_event() => print_event(event),
                    line = stdin.next_line(), if stdin_open => match line? {
                        Some(line) => match line.trim().split_once(' ') {
                            Some((to, text)) => match to.parse() {
                                Ok(to) => { peer.send(to, text); }
                                Err(error) => warn!(%error, "not a wallet address"),
                            },
                            None => warn!("usage: <0x-address> <text>"),
                        },
                        None => stdin_open = false,
                    },
                    _ = tokio::signal::ctrl_c() => return Ok(()),
                }
            }
        }
    }
}

fn print_event(event: Event) {
    match event {
        Event::Received { from, text, sent_at, via, .. } => {
            let via = if via == Via::Mailbox { " (mailbox)" } else { "" };
            println!("{from} [{sent_at}]{via}: {text}");
        }
        Event::Sent { id, to, device, via, .. } => info!(id = id.0, %to, %device, ?via, "sent"),
        Event::Receipt { id, from, kind, .. } => info!(%id, %from, ?kind, "receipt"),
        Event::SentElsewhere { to, text, sent_at, .. } => {
            println!("you → {to} [{sent_at}] (other device): {text}");
        }
        Event::Reachable => info!("reachable"),
        Event::Offline => warn!("every relay lost, reconnecting"),
        Event::NoDevices { to, .. } => warn!(%to, "no devices known for this address"),
        Event::Undeliverable { id, to, device, reason, .. } => {
            warn!(id = id.0, %to, %device, %reason, "undeliverable")
        }
    }
}
