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

use crate::{Delegation, RatchetKeys, signed};

const DOMAIN: &str = "outis/inbox-record/v1";

pub fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxRecord {
    pub delegation: Delegation,
    pub relays: Vec<String>,
    /// What a sender needs to start a ratchet session with the device.
    pub ratchet: RatchetKeys,
    /// Unix milliseconds. Relays keep the newest record per device, and a
    /// device that restarts must be able to replace the record it published
    /// a moment ago.
    pub issued_at: u64,
    pub public_key: Bytes,
    pub signature: Bytes,
}

#[derive(Serialize)]
struct Signed<'a> {
    delegation: &'a Delegation,
    relays: &'a [String],
    ratchet: &'a RatchetKeys,
    issued_at: u64,
}

impl InboxRecord {
    pub fn new(
        keypair: &Keypair,
        delegation: Delegation,
        relays: &[Multiaddr],
        ratchet: RatchetKeys,
    ) -> Result<Self> {
        Self::issued_at(keypair, delegation, relays, ratchet, now_millis())
    }

    /// `new` with an explicit timestamp — relays keep the newest record per
    /// device, so ordering is what tests need to control.
    pub fn issued_at(
        keypair: &Keypair,
        delegation: Delegation,
        relays: &[Multiaddr],
        ratchet: RatchetKeys,
        issued_at: u64,
    ) -> Result<Self> {
        let relays: Vec<String> = relays.iter().map(ToString::to_string).collect();
        let signature = signed::sign(
            keypair,
            DOMAIN,
            &Signed { delegation: &delegation, relays: &relays, ratchet: &ratchet, issued_at },
        )?;
        Ok(Self {
            delegation,
            relays,
            ratchet,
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
            &Signed {
                delegation: &self.delegation,
                relays: &self.relays,
                ratchet: &self.ratchet,
                issued_at: self.issued_at,
            },
            &self.signature,
        )
        .context("inbox record")?;
        self.relays()?;
        Ok(peer)
    }

    pub fn address(&self) -> Address {
        self.delegation.address()
    }

    /// Whether this record should replace `other` for the same device: newer
    /// wins, and two different records issued in the same millisecond are ordered
    /// by signature, so every relay settles on the same one and gossip
    /// stops.
    pub fn supersedes(&self, other: &InboxRecord) -> bool {
        (self.issued_at, &self.signature) > (other.issued_at, &other.signature)
    }

    /// Whether the device keeps a mailbox on `relay`.
    pub fn names_relay(&self, relay: &PeerId) -> bool {
        self.relays().unwrap_or_default().iter().any(|addr| {
            matches!(addr.iter().last(), Some(libp2p::multiaddr::Protocol::P2p(id)) if id == *relay)
        })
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
    use crate::testing::{delegated, keys, peer_keypair};

    fn relay() -> Multiaddr {
        "/ip4/127.0.0.1/tcp/4001/p2p/12D3KooWCa4Xz2rcWVjiZiwLbiX4RMtMHg2ci7GfSTUSbWqTbYVg"
            .parse()
            .unwrap()
    }

    #[test]
    fn verifies_and_names_the_device() {
        let (keypair, delegation) = delegated();
        let record = InboxRecord::new(&keypair, delegation, &[relay()], keys()).unwrap();
        assert_eq!(record.verify().unwrap(), keypair.public().to_peer_id());
        assert_eq!(record.relays().unwrap(), vec![relay()]);
    }

    #[test]
    fn rejects_a_swapped_relay_list() {
        let (keypair, delegation) = delegated();
        let mut record = InboxRecord::new(&keypair, delegation, &[relay()], keys()).unwrap();
        record.relays = vec!["/ip4/6.6.6.6/tcp/4001".into()];
        assert!(record.verify().is_err());
    }

    #[test]
    fn rejects_a_swapped_prekey() {
        // A relay handing out its own prekey to read the first message.
        let (keypair, delegation) = delegated();
        let mut record = InboxRecord::new(&keypair, delegation, &[relay()], keys()).unwrap();
        record.ratchet.prekey = Bytes::from([6u8; 32]);
        assert!(record.verify().is_err());
    }

    #[test]
    fn rejects_a_record_signed_by_another_device() {
        // A relay re-signing someone's delegation with its own key.
        let (_, delegation) = delegated();
        let record = InboxRecord::new(&peer_keypair(), delegation, &[relay()], keys()).unwrap();
        assert!(record.verify().is_err());
    }

    #[test]
    fn names_only_the_relays_it_lists() {
        let (keypair, delegation) = delegated();
        let record = InboxRecord::new(&keypair, delegation, &[relay()], keys()).unwrap();
        let listed = "12D3KooWCa4Xz2rcWVjiZiwLbiX4RMtMHg2ci7GfSTUSbWqTbYVg".parse().unwrap();
        assert!(record.names_relay(&listed));
        assert!(!record.names_relay(&peer_keypair().public().to_peer_id()));
    }

    #[test]
    fn same_second_records_have_one_winner() {
        let (keypair, delegation) = delegated();
        let a =
            InboxRecord::issued_at(&keypair, delegation.clone(), &[relay()], keys(), 10).unwrap();
        let b = InboxRecord::issued_at(&keypair, delegation.clone(), &[], keys(), 10).unwrap();
        assert_ne!(a.supersedes(&b), b.supersedes(&a));
        assert!(!a.supersedes(&a));
        let newer = InboxRecord::issued_at(&keypair, delegation, &[], keys(), 11).unwrap();
        assert!(newer.supersedes(&a) && newer.supersedes(&b));
    }

    #[test]
    fn rejects_a_bumped_timestamp() {
        let (keypair, delegation) = delegated();
        let mut record =
            InboxRecord::issued_at(&keypair, delegation, &[relay()], keys(), 10).unwrap();
        record.issued_at = 11;
        assert!(record.verify().is_err());
    }
}
