//! The Outis contract on Sonic, over JSON-RPC.
//!
//! Relays list themselves in it and senders prepay the relay they send
//! through. Nothing about messages goes there: a relay counts the mail it
//! stores and charges the total now and then. `contracts/src/Outis.sol` is
//! the source; `abi/Outis.json` is what `scripts/export-contract.sh` builds
//! from it.

use alloy::network::EthereumWallet;
use alloy::providers::{DynProvider, Provider, ProviderBuilder};
use alloy::signers::local::PrivateKeySigner;
use alloy::sol;
use anyhow::{Context, Result};
use libp2p::{Multiaddr, PeerId};

sol!(
    #[sol(rpc)]
    #[allow(missing_docs)]
    Outis,
    "abi/Outis.json"
);

pub use Outis::OutisInstance;
pub use alloy::primitives::{Address, U256};

/// Sonic mainnet.
pub const SONIC_RPC: &str = "https://rpc.soniclabs.com";
/// Sonic testnet (chain 14601).
pub const SONIC_TESTNET_RPC: &str = "https://rpc.testnet.soniclabs.com";
/// The Outis contract on Sonic testnet.
pub const TESTNET_CONTRACT: &str = "0xDef8fcc55e816997aDF30a0c2521C2E5876Ad342";

/// How many registry entries one view call reads.
const PAGE: u64 = 100;

/// What a relay needs to know before storing a sender's mail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quota {
    /// Messages the sender's credit still pays for.
    pub messages: U256,
    /// A withdrawal is under way: take no more mail from this sender.
    pub withdrawing: bool,
}

impl Quota {
    /// Whether one more message fits on top of `owed` not yet charged.
    pub fn allows(&self, owed: u64) -> bool {
        !self.withdrawing && self.messages > U256::from(owed)
    }
}

/// A relay as listed in the registry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub operator: Address,
    pub peer_id: PeerId,
    pub addrs: Vec<Multiaddr>,
    /// Wei per message left in a mailbox.
    pub price: U256,
    pub active: bool,
}

impl Listing {
    /// The addresses to dial, each ending in the relay's id.
    pub fn dial_addrs(&self) -> Vec<Multiaddr> {
        self.addrs.iter().map(|a| a.clone().with_p2p(self.peer_id).unwrap_or_else(|a| a)).collect()
    }
}

/// The contract at one address, read over RPC and, with a key, written to.
#[derive(Clone)]
pub struct Chain {
    contract: OutisInstance<DynProvider>,
    /// The account that signs, when there is one.
    account: Option<Address>,
}

impl Chain {
    /// Read-only access.
    pub fn read(rpc: &str, contract: Address) -> Result<Self> {
        let provider = ProviderBuilder::new().connect_http(rpc.parse().context("rpc url")?);
        Ok(Self { contract: Outis::new(contract, provider.erased()), account: None })
    }

    /// Access that signs transactions as `key`.
    pub fn signing(rpc: &str, contract: Address, key: PrivateKeySigner) -> Result<Self> {
        let account = key.address();
        let provider = ProviderBuilder::new()
            .wallet(EthereumWallet::from(key))
            .connect_http(rpc.parse().context("rpc url")?);
        Ok(Self { contract: Outis::new(contract, provider.erased()), account: Some(account) })
    }

    /// Deploys a fresh contract: for tests and local networks.
    pub async fn deploy(rpc: &str, key: PrivateKeySigner) -> Result<Self> {
        let account = key.address();
        let provider = ProviderBuilder::new()
            .wallet(EthereumWallet::from(key))
            .connect_http(rpc.parse().context("rpc url")?)
            .erased();
        let contract = Outis::deploy(provider).await.context("deploy Outis")?;
        Ok(Self { contract, account: Some(account) })
    }

    pub fn address(&self) -> Address {
        *self.contract.address()
    }

    /// The signing account.
    pub fn account(&self) -> Result<Address> {
        self.account.context("no signing key")
    }

    pub async fn quota(&self, sender: Address, operator: Address) -> Result<Quota> {
        let q = self.contract.quota(sender, operator).call().await.context("quota")?;
        Ok(Quota { messages: q.messages, withdrawing: q.withdrawing })
    }

    /// The signing relay takes `amount` wei from `sender`'s credit.
    pub async fn charge(&self, sender: Address, amount: U256) -> Result<()> {
        self.contract.charge(sender, amount).send().await?.watch().await.context("charge")?;
        Ok(())
    }

    /// The signing sender adds `amount` wei of credit with `operator`.
    pub async fn deposit(&self, operator: Address, amount: U256) -> Result<()> {
        self.contract
            .deposit(operator)
            .value(amount)
            .send()
            .await?
            .watch()
            .await
            .context("deposit")?;
        Ok(())
    }

    /// The signing sender asks `amount` back from `operator`.
    pub async fn request_withdraw(&self, operator: Address, amount: U256) -> Result<()> {
        self.contract
            .requestWithdraw(operator, amount)
            .send()
            .await?
            .watch()
            .await
            .context("requestWithdraw")?;
        Ok(())
    }

    /// The signing relay's own listing, if it has one.
    pub async fn listing(&self, operator: Address) -> Result<Option<Listing>> {
        let r = self.contract.relay(operator).call().await.context("relay")?;
        if r.peerId.is_empty() {
            return Ok(None);
        }
        listing(operator, r).map(Some)
    }

    /// Lists the signing account as relay `peer_id`, or updates its listing
    /// when the addresses or price changed. Returns whether a transaction was
    /// sent.
    pub async fn announce(
        &self,
        peer_id: PeerId,
        addrs: &[Multiaddr],
        price: U256,
    ) -> Result<bool> {
        let operator = self.account()?;
        // Sorted, and compared as a set: the order a relay learns its
        // addresses in changes from one start to the next, and a reshuffle
        // alone must not cost a transaction.
        let strings = sorted(addrs);
        let peer = peer_id.to_bytes().into();
        match self.listing(operator).await? {
            Some(l)
                if l.peer_id == peer_id
                    && sorted(&l.addrs) == strings
                    && l.price == price
                    && l.active =>
            {
                Ok(false)
            }
            Some(_) => {
                self.contract
                    .update(peer, strings, price)
                    .send()
                    .await?
                    .watch()
                    .await
                    .context("update")?;
                Ok(true)
            }
            None => {
                self.contract
                    .register(peer, strings, price)
                    .send()
                    .await?
                    .watch()
                    .await
                    .context("register")?;
                Ok(true)
            }
        }
    }

    /// Every active relay in the registry, page by page. Listings that do not
    /// parse are skipped: anyone can register anything.
    pub async fn relays(&self) -> Result<Vec<Listing>> {
        let count: u64 =
            self.contract.relayCount().call().await.context("relayCount")?.try_into()?;
        let mut out = Vec::new();
        let mut offset = 0;
        while offset < count {
            let page = self
                .contract
                .page(U256::from(offset), U256::from(PAGE))
                .call()
                .await
                .context("page")?;
            for (operator, r) in page.ops.into_iter().zip(page.rs) {
                if let Ok(l) = listing(operator, r)
                    && l.active
                {
                    out.push(l);
                }
            }
            offset += PAGE;
        }
        Ok(out)
    }
}

/// Addresses as text, sorted and deduplicated.
fn sorted(addrs: &[Multiaddr]) -> Vec<String> {
    let mut strings: Vec<String> = addrs.iter().map(ToString::to_string).collect();
    strings.sort();
    strings.dedup();
    strings
}

fn listing(operator: Address, r: Outis::Relay) -> Result<Listing> {
    Ok(Listing {
        operator,
        peer_id: PeerId::from_bytes(&r.peerId)?,
        addrs: r.addrs.iter().map(|a| a.parse()).collect::<Result<_, _>>()?,
        price: r.price,
        active: r.active,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy::node_bindings::Anvil;
    use libp2p::identity::Keypair;

    #[tokio::test]
    async fn relay_announces_sender_deposits_relay_charges() -> Result<()> {
        let anvil = Anvil::new().try_spawn()?;
        let rpc = anvil.endpoint();
        let key = |i: usize| PrivateKeySigner::from(anvil.keys()[i].clone());
        let deployed = Chain::deploy(&rpc, key(0)).await?;
        let relay = Chain::signing(&rpc, deployed.address(), key(1))?;
        let alice = Chain::signing(&rpc, deployed.address(), key(2))?;
        let reader = Chain::read(&rpc, deployed.address())?;

        let peer_id = Keypair::generate_ed25519().public().to_peer_id();
        let addrs: Vec<Multiaddr> =
            vec!["/ip4/1.2.3.4/udp/4001/quic-v1".parse()?, "/ip4/1.2.3.4/tcp/4001".parse()?];
        let price = U256::from(1_000_000_000_000_000u64);
        assert!(relay.announce(peer_id, &addrs, price).await?);
        assert!(!relay.announce(peer_id, &addrs, price).await?, "unchanged listing sends nothing");
        let reshuffled: Vec<Multiaddr> = addrs.iter().rev().cloned().collect();
        assert!(
            !relay.announce(peer_id, &reshuffled, price).await?,
            "the same addresses in another order send nothing"
        );

        let listed = reader.relays().await?;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].peer_id, peer_id);
        // Stored sorted.
        assert_eq!(listed[0].addrs, vec![addrs[1].clone(), addrs[0].clone()]);
        assert_eq!(listed[0].dial_addrs()[0], addrs[1].clone().with_p2p(peer_id).unwrap());

        let operator = relay.account()?;
        let sender = alice.account()?;
        assert!(!reader.quota(sender, operator).await?.allows(0));
        alice.deposit(operator, price * U256::from(10)).await?;
        let quota = reader.quota(sender, operator).await?;
        assert_eq!(quota.messages, U256::from(10));
        assert!(quota.allows(9) && !quota.allows(10));

        relay.charge(sender, price * U256::from(4)).await?;
        assert_eq!(reader.quota(sender, operator).await?.messages, U256::from(6));

        alice.request_withdraw(operator, price).await?;
        assert!(reader.quota(sender, operator).await?.withdrawing);
        Ok(())
    }
}
