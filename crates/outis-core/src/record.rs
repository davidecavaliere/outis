//! Where a device receives.
//!
//! An `InboxRecord` names the relays holding a device's mailbox. It carries
//! the device's wallet delegation and is signed by the device key, so the
//! relay list can change without a wallet prompt while still tracing back to
//! the wallet. Records are self-authenticating: anyone may store or forward
//! one, which is what lets relays share them.

use alloy_primitives::{Address, Bytes};
use anyhow::{Context, Result};
use libp2p::identity::Keypair;
use libp2p::{Multiaddr, PeerId};
use serde::{Deserialize, Serialize};

use crate::{Delegation, now, signed};

const DOMAIN: &str = "outis/inbox-record/v0";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxRecord {
    pub delegation: Delegation,
    pub relays: Vec<String>,
    pub issued_at: u64,
    pub public_key: Bytes,
    pub signature: Bytes,
}

#[derive(Serialize)]
struct Signed<'a> {
    delegation: &'a Delegation,
    relays: &'a [String],
    issued_at: u64,
}

impl InboxRecord {
    pub fn new(keypair: &Keypair, delegation: Delegation, relays: &[Multiaddr]) -> Result<Self> {
        Self::issued_at(keypair, delegation, relays, now())
    }

    /// `new` with an explicit timestamp — relays keep the newest record per
    /// device, so ordering is what tests need to control.
    pub fn issued_at(
        keypair: &Keypair,
        delegation: Delegation,
        relays: &[Multiaddr],
        issued_at: u64,
    ) -> Result<Self> {
        let relays: Vec<String> = relays.iter().map(ToString::to_string).collect();
        let signature = signed::sign(
            keypair,
            DOMAIN,
            &Signed { delegation: &delegation, relays: &relays, issued_at },
        )?;
        Ok(Self {
            delegation,
            relays,
            issued_at,
            public_key: Bytes::from(keypair.public().encode_protobuf()),
            signature,
        })
    }

    /// Checks the wallet delegation and the device signature; returns the
    /// device's PeerId.
    pub fn verify(&self) -> Result<PeerId> {
        self.delegation.verify()?;
        let peer = self.delegation.peer_id()?;
        signed::verify(
            &self.public_key,
            &peer,
            DOMAIN,
            &Signed { delegation: &self.delegation, relays: &self.relays, issued_at: self.issued_at },
            &self.signature,
        )
        .context("inbox record")?;
        self.relays()?;
        Ok(peer)
    }

    pub fn address(&self) -> Address {
        self.delegation.address()
    }

    pub fn relays(&self) -> Result<Vec<Multiaddr>> {
        self.relays
            .iter()
            .map(|r| r.parse().with_context(|| format!("invalid relay address {r}")))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{delegated, peer_keypair};

    fn relay() -> Multiaddr {
        "/ip4/127.0.0.1/tcp/4001/p2p/12D3KooWCa4Xz2rcWVjiZiwLbiX4RMtMHg2ci7GfSTUSbWqTbYVg"
            .parse()
            .unwrap()
    }

    #[test]
    fn verifies_and_names_the_device() {
        let (keypair, delegation) = delegated();
        let record = InboxRecord::new(&keypair, delegation, &[relay()]).unwrap();
        assert_eq!(record.verify().unwrap(), keypair.public().to_peer_id());
        assert_eq!(record.relays().unwrap(), vec![relay()]);
    }

    #[test]
    fn rejects_a_swapped_relay_list() {
        let (keypair, delegation) = delegated();
        let mut record = InboxRecord::new(&keypair, delegation, &[relay()]).unwrap();
        record.relays = vec!["/ip4/6.6.6.6/tcp/4001".into()];
        assert!(record.verify().is_err());
    }

    #[test]
    fn rejects_a_record_signed_by_another_device() {
        // A relay re-signing someone's delegation with its own key.
        let (_, delegation) = delegated();
        let record = InboxRecord::new(&peer_keypair(), delegation, &[relay()]).unwrap();
        assert!(record.verify().is_err());
    }

    #[test]
    fn rejects_a_bumped_timestamp() {
        let (keypair, delegation) = delegated();
        let mut record = InboxRecord::issued_at(&keypair, delegation, &[relay()], 10).unwrap();
        record.issued_at = 11;
        assert!(record.verify().is_err());
    }
}
