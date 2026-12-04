//! The relay's durable state: inbox records and mailboxes, as plain files.
//!
//! ```text
//! <data>/records/<peer-id>.json        latest InboxRecord per device
//! <data>/mailbox/<peer-id>/<id>.json   one Envelope per file
//! ```
//!
//! Files rather than a database so a restart loses nothing (`smp-server`
//! without `--store-log` loses every queue) and an operator can inspect it
//! with `ls`. The relay never holds a key that opens an envelope.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use libp2p::PeerId;
use outis_core::wire::Mail;
use outis_core::{Address, Envelope, InboxRecord};
use tracing::warn;

/// Per-device cap: past it a mailbox refuses deposits until drained.
const MAX_MAIL_PER_DEVICE: usize = 1000;
/// Most envelopes returned by one Fetch.
const FETCH_BATCH: usize = 100;

pub struct Store {
    dir: PathBuf,
    records: HashMap<PeerId, InboxRecord>,
    counter: AtomicU64,
}

impl Store {
    pub fn open(dir: &Path) -> Result<Self> {
        fs::create_dir_all(dir.join("records"))?;
        fs::create_dir_all(dir.join("mailbox"))?;

        let mut records = HashMap::new();
        for entry in fs::read_dir(dir.join("records"))? {
            let path = entry?.path();
            let loaded = fs::read_to_string(&path)
                .map_err(anyhow::Error::from)
                .and_then(|t| Ok(serde_json::from_str::<InboxRecord>(&t)?))
                .and_then(|r| Ok((r.verify()?, r)));
            match loaded {
                Ok((peer, record)) => {
                    records.insert(peer, record);
                }
                Err(error) => warn!(path = %path.display(), %error, "skipping unreadable record"),
            }
        }

        Ok(Self { dir: dir.to_owned(), records, counter: AtomicU64::new(0) })
    }

    pub fn record_count(&self) -> usize {
        self.records.len()
    }

    /// Keeps the newest record per device. Returns whether it replaced
    /// anything.
    pub fn publish(&mut self, record: InboxRecord) -> Result<bool> {
        let peer = record.verify()?;
        if let Some(current) = self.records.get(&peer) {
            ensure!(
                record.issued_at >= current.issued_at,
                "record is older than the one already held"
            );
        }
        let path = self.dir.join("records").join(format!("{peer}.json"));
        fs::write(&path, serde_json::to_vec(&record)?)
            .with_context(|| format!("writing {}", path.display()))?;
        Ok(self.records.insert(peer, record).is_some())
    }

    pub fn lookup(&self, address: Address) -> Vec<InboxRecord> {
        self.records.values().filter(|r| r.address() == address).cloned().collect()
    }

    /// Only devices that published a record here get a mailbox here; anything
    /// else would let a sender fill the disk under made-up PeerIds.
    pub fn deposit(&self, to: &PeerId, envelope: &Envelope) -> Result<String> {
        if !self.records.contains_key(to) {
            bail!("no inbox for {to} on this relay");
        }
        let dir = self.mailbox(to);
        fs::create_dir_all(&dir)?;
        ensure!(fs::read_dir(&dir)?.count() < MAX_MAIL_PER_DEVICE, "mailbox for {to} is full");

        // Sortable by arrival: nanoseconds, then a counter for ties.
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let id = format!("{nanos:024}-{:08}", self.counter.fetch_add(1, Ordering::Relaxed));
        fs::write(dir.join(format!("{id}.json")), serde_json::to_vec(envelope)?)?;
        Ok(id)
    }

    pub fn fetch(&self, peer: &PeerId) -> Result<Vec<Mail>> {
        let dir = self.mailbox(peer);
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut ids: Vec<String> = fs::read_dir(&dir)?
            .filter_map(|e| e.ok()?.file_name().to_str()?.strip_suffix(".json").map(str::to_owned))
            .collect();
        ids.sort();
        ids.truncate(FETCH_BATCH);

        ids.into_iter()
            .map(|id| {
                let bytes = fs::read(dir.join(format!("{id}.json")))?;
                Ok(Mail { envelope: serde_json::from_slice(&bytes)?, id })
            })
            .collect()
    }

    /// Deletes delivered mail. Ids are checked against the format `deposit`
    /// generates, so an ack cannot name a path outside the mailbox.
    pub fn ack(&self, peer: &PeerId, ids: &[String]) -> Result<usize> {
        let dir = self.mailbox(peer);
        let mut removed = 0;
        for id in ids {
            ensure!(
                !id.is_empty() && id.chars().all(|c| c.is_ascii_digit() || c == '-'),
                "malformed mail id {id:?}"
            );
            if fs::remove_file(dir.join(format!("{id}.json"))).is_ok() {
                removed += 1;
            }
        }
        Ok(removed)
    }

    fn mailbox(&self, peer: &PeerId) -> PathBuf {
        self.dir.join("mailbox").join(peer.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy_signer::SignerSync;
    use alloy_signer_local::PrivateKeySigner;
    use libp2p::Multiaddr;
    use libp2p::identity::Keypair;
    use outis_core::{Bytes, DelegationRequest};

    fn relay() -> Multiaddr {
        "/ip4/127.0.0.1/tcp/4001/p2p/12D3KooWCa4Xz2rcWVjiZiwLbiX4RMtMHg2ci7GfSTUSbWqTbYVg"
            .parse()
            .unwrap()
    }

    /// A device of `wallet` and its inbox record, issued at `at`.
    fn device(wallet: &PrivateKeySigner, at: u64) -> (Keypair, InboxRecord) {
        let keypair = Keypair::generate_ed25519();
        (keypair.clone(), record(wallet, &keypair, at))
    }

    fn record(wallet: &PrivateKeySigner, keypair: &Keypair, at: u64) -> InboxRecord {
        let request =
            DelegationRequest::new(wallet.address(), keypair.public().to_peer_id(), [9; 32]);
        let signature = wallet.sign_message_sync(request.message().as_bytes()).unwrap();
        let delegation = request.complete(Bytes::from(signature.as_bytes().to_vec())).unwrap();
        InboxRecord::issued_at(keypair, delegation, &[relay()], at).unwrap()
    }

    fn envelope(n: u8) -> Envelope {
        Envelope {
            ephemeral: Bytes::from(vec![n; 32]),
            nonce: Bytes::from(vec![n; 12]),
            ciphertext: Bytes::from(vec![n; 48]),
        }
    }

    fn peer(keypair: &Keypair) -> PeerId {
        keypair.public().to_peer_id()
    }

    #[test]
    fn keeps_the_newest_record_per_device() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        let wallet = PrivateKeySigner::random();
        let (keypair, first) = device(&wallet, 10);

        assert!(!store.publish(first).unwrap());
        assert!(store.publish(record(&wallet, &keypair, 20)).unwrap());
        assert!(store.publish(record(&wallet, &keypair, 15)).is_err(), "older record accepted");
        assert_eq!(store.lookup(wallet.address())[0].issued_at, 20);
    }

    #[test]
    fn refuses_an_invalid_record() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        let (_, mut forged) = device(&PrivateKeySigner::random(), 10);
        forged.relays = vec!["/ip4/6.6.6.6/tcp/1".into()];
        assert!(store.publish(forged).is_err());
        assert_eq!(store.record_count(), 0);
    }

    #[test]
    fn lookup_returns_every_device_of_an_address_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        let alice = PrivateKeySigner::random();
        let bob = PrivateKeySigner::random();
        for (wallet, at) in [(&alice, 1), (&alice, 2), (&bob, 3)] {
            store.publish(device(wallet, at).1).unwrap();
        }
        assert_eq!(store.lookup(alice.address()).len(), 2);
        assert_eq!(store.lookup(bob.address()).len(), 1);
        assert!(store.lookup(PrivateKeySigner::random().address()).is_empty());
    }

    #[test]
    fn refuses_mail_for_a_device_without_a_record_here() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let stranger = Keypair::generate_ed25519();
        assert!(store.deposit(&peer(&stranger), &envelope(1)).is_err());
    }

    #[test]
    fn delivers_in_arrival_order_only_to_its_owner_until_acked() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        let (bob, record) = device(&PrivateKeySigner::random(), 1);
        store.publish(record).unwrap();
        for n in 1..=3 {
            store.deposit(&peer(&bob), &envelope(n)).unwrap();
        }

        let other = Keypair::generate_ed25519();
        assert!(store.fetch(&peer(&other)).unwrap().is_empty());

        let mail = store.fetch(&peer(&bob)).unwrap();
        let order: Vec<u8> = mail.iter().map(|m| m.envelope.ephemeral[0]).collect();
        assert_eq!(order, [1, 2, 3]);
        assert_eq!(store.fetch(&peer(&bob)).unwrap().len(), 3, "fetch alone must not delete");

        let ids: Vec<String> = mail.into_iter().map(|m| m.id).collect();
        assert_eq!(store.ack(&peer(&other), &ids).unwrap(), 0, "acked another device's mail");
        assert_eq!(store.ack(&peer(&bob), &ids).unwrap(), 3);
        assert!(store.fetch(&peer(&bob)).unwrap().is_empty());
    }

    #[test]
    fn ack_cannot_escape_the_mailbox() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let bob = Keypair::generate_ed25519();
        for id in ["../../records/x", "/etc/passwd", "a.json", ""] {
            assert!(store.ack(&peer(&bob), &[id.to_owned()]).is_err(), "accepted {id:?}");
        }
    }

    #[test]
    fn full_mailbox_refuses_deposits() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        let (bob, record) = device(&PrivateKeySigner::random(), 1);
        store.publish(record).unwrap();
        for _ in 0..MAX_MAIL_PER_DEVICE {
            store.deposit(&peer(&bob), &envelope(0)).unwrap();
        }
        assert!(store.deposit(&peer(&bob), &envelope(0)).is_err());
        assert_eq!(store.fetch(&peer(&bob)).unwrap().len(), FETCH_BATCH);
    }

    #[test]
    fn records_and_mail_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let wallet = PrivateKeySigner::random();
        let (bob, record) = device(&wallet, 1);
        {
            let mut store = Store::open(dir.path()).unwrap();
            store.publish(record).unwrap();
            store.deposit(&peer(&bob), &envelope(7)).unwrap();
        }
        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.lookup(wallet.address()).len(), 1);
        assert_eq!(store.fetch(&peer(&bob)).unwrap()[0].envelope, envelope(7));
    }
}
