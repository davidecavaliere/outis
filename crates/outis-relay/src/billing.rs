//! Paid mailboxes: the relay's side of the Outis contract.
//!
//! Before storing mail for someone offline, the relay checks on chain that
//! the sender's wallet has credit with it and is not withdrawing. It counts
//! what it stored and charges the total every `charge_every`, one transaction
//! per sender, never one per message. Direct sends, fetching and being pushed
//! mail cost nothing and never reach this module.
//!
//! The count lives in `owed.json` in the data dir, so a restart does not
//! forget what is owed. A crash between a charge going through and the file
//! being written can charge that batch twice; the contract caps it at what
//! the sender deposited.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use alloy::primitives::{Address, U256};
use alloy::signers::local::PrivateKeySigner;
use anyhow::{Context, Result};
use libp2p::{Multiaddr, PeerId};
use outis_chain::{Chain, Quota};
use tokio::sync::mpsc;
use tracing::{info, warn};

/// How long a quota read from chain is trusted when it lets mail in.
const QUOTA_TTL: Duration = Duration::from_secs(30);
/// How long a refusal stands before credit is read again: a sender who just
/// deposited should not wait long.
const REFUSAL_TTL: Duration = Duration::from_secs(3);

pub struct ChainConfig {
    pub rpc: String,
    pub contract: Address,
    /// The operator account: lists the relay and receives what it charges.
    pub key: PrivateKeySigner,
    /// Wei per message left in a mailbox.
    pub price: U256,
    pub charge_every: Duration,
}

pub(crate) enum Event {
    Quota(Address, Result<Quota>),
    Charged(Address, u64, Result<()>),
}

/// Whether mail from a sender can be stored right now.
pub(crate) enum Decision {
    Allow,
    Deny(String),
    /// The quota is being read; ask again when it arrives.
    Wait,
}

pub(crate) struct Billing {
    chain: Chain,
    operator: Address,
    price: U256,
    pub(crate) charge_every: Duration,
    /// Messages stored and not charged yet, including those being charged.
    owed: HashMap<Address, u64>,
    /// Messages in a charge on its way, per sender.
    charging: HashMap<Address, u64>,
    quotas: HashMap<Address, (Quota, Instant)>,
    fetching: HashSet<Address>,
    path: PathBuf,
    events: mpsc::UnboundedSender<Event>,
}

impl Billing {
    pub(crate) fn open(
        config: ChainConfig,
        data_dir: &std::path::Path,
        events: mpsc::UnboundedSender<Event>,
    ) -> Result<Self> {
        let operator = config.key.address();
        let chain = Chain::signing(&config.rpc, config.contract, config.key)?;
        let path = data_dir.join("owed.json");
        let owed = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).context("owed.json")?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => HashMap::new(),
            Err(e) => return Err(e.into()),
        };
        info!(%operator, contract = %config.contract, price = %config.price, "paid mailboxes");
        Ok(Self {
            chain,
            operator,
            price: config.price,
            charge_every: config.charge_every,
            owed,
            charging: HashMap::new(),
            quotas: HashMap::new(),
            fetching: HashSet::new(),
            path,
            events,
        })
    }

    /// Lists this relay in the registry, or updates the listing, in the
    /// background.
    pub(crate) fn announce(&self, peer_id: PeerId, addrs: Vec<Multiaddr>) {
        let chain = self.chain.clone();
        let price = self.price;
        tokio::spawn(async move {
            match chain.announce(peer_id, &addrs, price).await {
                Ok(true) => info!(?addrs, "listed in the registry"),
                Ok(false) => info!("registry listing up to date"),
                Err(error) => warn!(%error, "could not list in the registry"),
            }
        });
    }

    pub(crate) fn check(&mut self, sender: Address) -> Decision {
        let owed = self.owed.get(&sender).copied().unwrap_or(0);
        match self.quotas.get(&sender) {
            Some((quota, at))
                if at.elapsed() < if quota.allows(owed) { QUOTA_TTL } else { REFUSAL_TTL } =>
            {
                if quota.withdrawing {
                    Decision::Deny("sender is withdrawing its credit".into())
                } else if quota.allows(owed) {
                    Decision::Allow
                } else {
                    Decision::Deny("no credit left with this relay".into())
                }
            }
            _ => {
                if self.fetching.insert(sender) {
                    let chain = self.chain.clone();
                    let operator = self.operator;
                    let events = self.events.clone();
                    tokio::spawn(async move {
                        let quota = chain.quota(sender, operator).await;
                        let _ = events.send(Event::Quota(sender, quota));
                    });
                }
                Decision::Wait
            }
        }
    }

    /// A quota arrived. On failure the sender's mail is refused this time;
    /// the next deposit reads it again.
    pub(crate) fn on_quota(&mut self, sender: Address, quota: &Result<Quota>) {
        self.fetching.remove(&sender);
        match quota {
            Ok(q) => {
                self.quotas.insert(sender, (*q, Instant::now()));
            }
            Err(error) => {
                warn!(%error, "could not read credit");
                self.quotas.remove(&sender);
            }
        }
    }

    pub(crate) fn stored(&mut self, sender: Address) {
        *self.owed.entry(sender).or_default() += 1;
        self.save();
    }

    /// Sends one charge per sender owed anything, one after the other from a
    /// single task so the operator's nonces never race.
    pub(crate) fn charge(&mut self) {
        if self.price.is_zero() {
            self.owed.clear();
            return;
        }
        let batch: Vec<(Address, u64)> = self
            .owed
            .iter()
            .filter(|(s, _)| !self.charging.contains_key(*s))
            .map(|(s, n)| (*s, *n))
            .filter(|(_, n)| *n > 0)
            .collect();
        if batch.is_empty() {
            return;
        }
        for (sender, n) in &batch {
            self.charging.insert(*sender, *n);
        }
        let chain = self.chain.clone();
        let price = self.price;
        let events = self.events.clone();
        tokio::spawn(async move {
            for (sender, n) in batch {
                let result = chain.charge(sender, price * U256::from(n)).await;
                let _ = events.send(Event::Charged(sender, n, result));
            }
        });
    }

    pub(crate) fn on_charged(&mut self, sender: Address, n: u64, result: Result<()>) {
        self.charging.remove(&sender);
        match result {
            Ok(()) => {
                if let Some(owed) = self.owed.get_mut(&sender) {
                    *owed = owed.saturating_sub(n);
                    if *owed == 0 {
                        self.owed.remove(&sender);
                    }
                }
                // The quota just went down; read it fresh next time.
                self.quotas.remove(&sender);
                self.save();
                info!(messages = n, "charged");
            }
            Err(error) => warn!(%error, messages = n, "charge failed; kept for the next round"),
        }
    }

    fn save(&self) {
        let result = serde_json::to_vec(&self.owed)
            .map_err(anyhow::Error::from)
            .and_then(|bytes| Ok(fs::write(&self.path, bytes)?));
        if let Err(error) = result {
            warn!(%error, "could not save owed.json");
        }
    }
}
