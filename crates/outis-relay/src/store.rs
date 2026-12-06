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
use negentropy::{Id, Negentropy, NegentropyStorageVector};
use outis_core::wire::Mail;
use outis_core::{Address, Envelope, InboxRecord};
use sha2::{Digest, Sha256};
use tracing::warn;

/// Per-device cap: past it a mailbox refuses deposits until drained.
const MAX_MAIL_PER_DEVICE: usize = 1000;
/// Most envelopes returned by one Fetch.
const FETCH_BATCH: usize = 100;

/// What publishing a record did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Published {
    Added,
    Replaced,
    /// Already held: nothing to pass on.
    Unchanged,
}

/// Largest reconciliation message, in bytes; past it negentropy splits the
/// work over more rounds. Well under the codec's limit once hex-encoded.
const FRAME_LIMIT: u64 = 64 * 1024;

/// One step of a reconciliation, from the side catching up.
#[derive(Debug, Default)]
pub struct Step {
    pub have: Vec<Id>,
    pub need: Vec<Id>,
    pub next: Option<Vec<u8>>,
}

/// How reconciliation names a record: the SHA-256 of its JSON. Relays hold
/// the same bytes for the same record, so they derive the same id.
pub fn record_id(record: &InboxRecord) -> Result<Id> {
    Ok(Id::from_byte_array(Sha256::digest(serde_json::to_vec(record)?).into()))
}

struct Index {
    /// (issued_at, id) per record, sorted: what negentropy reconciles.
    items: NegentropyStorageVector,
    by_id: HashMap<Id, PeerId>,
}

pub struct Store {
    dir: PathBuf,
    /// This relay: deposits are taken only from devices whose record names it.
    me: PeerId,
    records: HashMap<PeerId, InboxRecord>,
    counter: AtomicU64,
    /// Reconciliation's view of the records, built on demand and dropped
    /// on every change.
    index: Option<Index>,
}

impl Store {
    pub fn open(dir: &Path, me: PeerId) -> Result<Self> {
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

        Ok(Self { dir: dir.to_owned(), me, records, counter: AtomicU64::new(0), index: None })
    }

    pub fn record_count(&self) -> usize {
        self.records.len()
    }

    /// Keeps the newest record per device, whether the device published it
    /// here or another relay passed it on.
    pub fn publish(&mut self, record: InboxRecord) -> Result<Published> {
        let peer = record.verify()?;
        let published = match self.records.get(&peer) {
            Some(current) if *current == record => return Ok(Published::Unchanged),
            Some(current) => {
                ensure!(record.supersedes(current), "record is older than the one already held");
                Published::Replaced
            }
            None => Published::Added,
        };
        let path = self.dir.join("records").join(format!("{peer}.json"));
        fs::write(&path, serde_json::to_vec(&record)?)
            .with_context(|| format!("writing {}", path.display()))?;
        self.records.insert(peer, record);
        self.index = None;
        Ok(published)
    }

    pub fn lookup(&self, address: Address) -> Vec<InboxRecord> {
        self.records.values().filter(|r| r.address() == address).cloned().collect()
    }

    /// Opens a reconciliation with another relay's store.
    pub fn reconcile_start(&mut self) -> Result<Vec<u8>> {
        let mut session = Negentropy::borrowed(&self.index()?.items, FRAME_LIMIT)?;
        Ok(session.initiate()?)
    }

    /// The other side's turn: answers a round from the relay catching up.
    pub fn reconcile_answer(&mut self, query: &[u8]) -> Result<Vec<u8>> {
        let mut session = Negentropy::borrowed(&self.index()?.items, FRAME_LIMIT)?;
        Ok(session.reconcile(query)?)
    }

    /// The catching-up side's next step: the ids only this store has, the
    /// ids only the other has, and the next round's query unless that was
    /// the last. Neither side keeps state between rounds.
    pub fn reconcile_step(&mut self, reply: &[u8]) -> Result<Step> {
        let mut session = Negentropy::borrowed(&self.index()?.items, FRAME_LIMIT)?;
        session.set_initiator();
        let mut step = Step::default();
        step.next = session.reconcile_with_ids(reply, &mut step.have, &mut step.need)?;
        Ok(step)
    }

    /// The records reconciliation named, of those still held.
    pub fn by_ids(&mut self, ids: &[Id]) -> Result<Vec<InboxRecord>> {
        let index = self.index()?;
        let peers: Vec<PeerId> = ids.iter().filter_map(|id| index.by_id.get(id).copied()).collect();
        Ok(peers.iter().filter_map(|peer| self.records.get(peer).cloned()).collect())
    }

    fn index(&mut self) -> Result<&Index> {
        if self.index.is_none() {
            let mut items = NegentropyStorageVector::with_capacity(self.records.len());
            let mut by_id = HashMap::with_capacity(self.records.len());
            for (peer, record) in &self.records {
                let id = record_id(record)?;
                items.insert(record.issued_at, id)?;
                by_id.insert(id, *peer);
            }
            items.seal()?;
            self.index = Some(Index { items, by_id });
        }
        Ok(self.index.as_ref().expect("just built"))
    }

    /// The newest record held for a device.
    pub fn record(&self, peer: &PeerId) -> Option<&InboxRecord> {
        self.records.get(peer)
    }

    /// Mail waits on the sender's relay, so a deposit is taken only from a
    /// device whose record names this relay, for a device the directory
    /// knows: anything else would let anyone fill the disk under made-up
    /// PeerIds.
    /// Whether `from` may leave mail for `to` here; if so, the wallet that
    /// pays for it.
    pub fn can_deposit(&self, from: &PeerId, to: &PeerId) -> Result<Address> {
        let Some(sender) = self.records.get(from).filter(|r| r.names_relay(&self.me)) else {
            bail!("{from} does not send through this relay");
        };
        if !self.records.contains_key(to) {
            bail!("no inbox record for {to}");
        }
        Ok(sender.address())
    }

    pub fn deposit(&self, from: &PeerId, to: &PeerId, envelope: &Envelope) -> Result<String> {
        self.can_deposit(from, to)?;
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

    /// Devices with mail waiting here.
    pub fn pending(&self) -> Result<Vec<PeerId>> {
        let mut devices = Vec::new();
        for entry in fs::read_dir(self.dir.join("mailbox"))? {
            let entry = entry?;
            if fs::read_dir(entry.path())?.next().is_some()
                && let Some(peer) = entry.file_name().to_str().and_then(|n| n.parse().ok())
            {
                devices.push(peer);
            }
        }
        Ok(devices)
    }

    pub fn has_mail(&self, peer: &PeerId) -> bool {
        fs::read_dir(self.mailbox(peer)).is_ok_and(|mut d| d.next().is_some())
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
    use outis_core::{Bytes, DelegationRequest, RatchetKeys};

    fn relay() -> Multiaddr {
        "/ip4/127.0.0.1/tcp/4001/p2p/12D3KooWCa4Xz2rcWVjiZiwLbiX4RMtMHg2ci7GfSTUSbWqTbYVg"
            .parse()
            .unwrap()
    }

    /// The relay `relay()` names: the store under test.
    fn here() -> PeerId {
        "12D3KooWCa4Xz2rcWVjiZiwLbiX4RMtMHg2ci7GfSTUSbWqTbYVg".parse().unwrap()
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
        InboxRecord::issued_at(keypair, delegation, &[relay()], keys(), at).unwrap()
    }

    fn keys() -> RatchetKeys {
        RatchetKeys { identity: Bytes::from([1u8; 32]), prekey: Bytes::from([2u8; 32]) }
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
        let mut store = Store::open(dir.path(), here()).unwrap();
        let wallet = PrivateKeySigner::random();
        let (keypair, first) = device(&wallet, 10);

        assert_eq!(store.publish(first.clone()).unwrap(), Published::Added);
        assert_eq!(store.publish(first).unwrap(), Published::Unchanged);
        assert_eq!(store.publish(record(&wallet, &keypair, 20)).unwrap(), Published::Replaced);
        assert!(store.publish(record(&wallet, &keypair, 15)).is_err(), "older record accepted");
        assert_eq!(store.lookup(wallet.address())[0].issued_at, 20);
    }

    #[test]
    fn refuses_an_invalid_record() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path(), here()).unwrap();
        let (_, mut forged) = device(&PrivateKeySigner::random(), 10);
        forged.relays = vec!["/ip4/6.6.6.6/tcp/1".into()];
        assert!(store.publish(forged).is_err());
        assert_eq!(store.record_count(), 0);
    }

    #[test]
    fn lookup_returns_every_device_of_an_address_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path(), here()).unwrap();
        let alice = PrivateKeySigner::random();
        let bob = PrivateKeySigner::random();
        for (wallet, at) in [(&alice, 1), (&alice, 2), (&bob, 3)] {
            store.publish(device(wallet, at).1).unwrap();
        }
        assert_eq!(store.lookup(alice.address()).len(), 2);
        assert_eq!(store.lookup(bob.address()).len(), 1);
        assert!(store.lookup(PrivateKeySigner::random().address()).is_empty());
    }

    /// A device sending through this relay: its record names it.
    fn sender(store: &mut Store) -> PeerId {
        let (keypair, record) = device(&PrivateKeySigner::random(), 1);
        store.publish(record).unwrap();
        peer(&keypair)
    }

    #[test]
    fn refuses_mail_for_an_unknown_device() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path(), here()).unwrap();
        let alice = sender(&mut store);
        let stranger = Keypair::generate_ed25519();
        assert!(store.deposit(&alice, &peer(&stranger), &envelope(1)).is_err());
    }

    #[test]
    fn refuses_mail_from_a_sender_of_another_relay() {
        // Its record came by gossip; its mail waits on its own relay.
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path(), here()).unwrap();
        let (bob, record) = device(&PrivateKeySigner::random(), 1);
        store.publish(record).unwrap();
        let carol = Keypair::generate_ed25519();
        store.publish(elsewhere(&carol)).unwrap();
        assert!(store.deposit(&peer(&carol), &peer(&bob), &envelope(1)).is_err());
        let stranger = Keypair::generate_ed25519();
        assert!(store.deposit(&peer(&stranger), &peer(&bob), &envelope(1)).is_err());
    }

    #[test]
    fn holds_mail_for_a_device_that_receives_elsewhere() {
        // The recipient's record came by gossip and names another relay.
        // This relay keeps the mail and pushes it.
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path(), here()).unwrap();
        let alice = sender(&mut store);
        let bob = Keypair::generate_ed25519();
        store.publish(elsewhere(&bob)).unwrap();
        assert!(!store.has_mail(&peer(&bob)));
        store.deposit(&alice, &peer(&bob), &envelope(1)).unwrap();
        assert!(store.has_mail(&peer(&bob)));
        assert_eq!(store.pending().unwrap(), vec![peer(&bob)]);
    }

    /// A record for `keypair` naming a relay other than this store's.
    fn elsewhere(keypair: &Keypair) -> InboxRecord {
        let other: Multiaddr =
            "/ip4/127.0.0.1/tcp/4009/p2p/12D3KooWRBy97UB99e3J6hiPesre1MZeuNQvfan4gBziswrRJsNK"
                .parse()
                .unwrap();
        let delegation = record(&PrivateKeySigner::random(), keypair, 1).delegation;
        InboxRecord::issued_at(keypair, delegation, &[other], keys(), 1).unwrap()
    }

    #[test]
    fn delivers_in_arrival_order_only_to_its_owner_until_acked() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path(), here()).unwrap();
        let (bob, record) = device(&PrivateKeySigner::random(), 1);
        store.publish(record).unwrap();
        let alice = sender(&mut store);
        for n in 1..=3 {
            store.deposit(&alice, &peer(&bob), &envelope(n)).unwrap();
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
        let store = Store::open(dir.path(), here()).unwrap();
        let bob = Keypair::generate_ed25519();
        for id in ["../../records/x", "/etc/passwd", "a.json", ""] {
            assert!(store.ack(&peer(&bob), &[id.to_owned()]).is_err(), "accepted {id:?}");
        }
    }

    #[test]
    fn full_mailbox_refuses_deposits() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path(), here()).unwrap();
        let (bob, record) = device(&PrivateKeySigner::random(), 1);
        store.publish(record).unwrap();
        let alice = sender(&mut store);
        for _ in 0..MAX_MAIL_PER_DEVICE {
            store.deposit(&alice, &peer(&bob), &envelope(0)).unwrap();
        }
        assert!(store.deposit(&alice, &peer(&bob), &envelope(0)).is_err());
        assert_eq!(store.fetch(&peer(&bob)).unwrap().len(), FETCH_BATCH);
    }

    #[test]
    fn records_and_mail_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let wallet = PrivateKeySigner::random();
        let (bob, record) = device(&wallet, 1);
        {
            let mut store = Store::open(dir.path(), here()).unwrap();
            store.publish(record).unwrap();
            let alice = sender(&mut store);
            store.deposit(&alice, &peer(&bob), &envelope(7)).unwrap();
        }
        let store = Store::open(dir.path(), here()).unwrap();
        assert_eq!(store.lookup(wallet.address()).len(), 1);
        assert_eq!(store.fetch(&peer(&bob)).unwrap()[0].envelope, envelope(7));
    }

    /// Runs reconciliation from `a`'s side to the end; returns what `a`
    /// found only it has and only `b` has, and the number of rounds.
    fn reconcile(a: &mut Store, b: &mut Store) -> (Vec<InboxRecord>, Vec<InboxRecord>, usize) {
        let (mut have, mut need, mut rounds) = (Vec::new(), Vec::new(), 0);
        let mut query = a.reconcile_start().unwrap();
        loop {
            rounds += 1;
            let reply = b.reconcile_answer(&query).unwrap();
            let step = a.reconcile_step(&reply).unwrap();
            have.extend(a.by_ids(&step.have).unwrap());
            need.extend(b.by_ids(&step.need).unwrap());
            match step.next {
                Some(next) => query = next,
                None => return (have, need, rounds),
            }
        }
    }

    #[test]
    fn reconciliation_finds_exactly_the_records_that_differ() {
        let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let mut a = Store::open(dir_a.path(), here()).unwrap();
        let mut b = Store::open(dir_b.path(), here()).unwrap();

        let shared: Vec<InboxRecord> =
            (0..200).map(|n| device(&PrivateKeySigner::random(), n).1).collect();
        for record in &shared {
            a.publish(record.clone()).unwrap();
            b.publish(record.clone()).unwrap();
        }
        let (_, only_a) = device(&PrivateKeySigner::random(), 1_000);
        let (_, only_b) = device(&PrivateKeySigner::random(), 5);
        a.publish(only_a.clone()).unwrap();
        b.publish(only_b.clone()).unwrap();

        let (have, need, _) = reconcile(&mut a, &mut b);
        assert_eq!(have, vec![only_a]);
        assert_eq!(need, vec![only_b]);
    }

    #[test]
    fn reconciliation_of_equal_stores_is_one_round_with_nothing_to_send() {
        let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let mut a = Store::open(dir_a.path(), here()).unwrap();
        let mut b = Store::open(dir_b.path(), here()).unwrap();
        for n in 0..200 {
            let record = device(&PrivateKeySigner::random(), n).1;
            a.publish(record.clone()).unwrap();
            b.publish(record).unwrap();
        }
        let (have, need, rounds) = reconcile(&mut a, &mut b);
        assert!(have.is_empty() && need.is_empty());
        assert_eq!(rounds, 1);
    }

    #[test]
    fn reconciliation_sees_a_newer_record_for_the_same_device() {
        let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let mut a = Store::open(dir_a.path(), here()).unwrap();
        let mut b = Store::open(dir_b.path(), here()).unwrap();
        let wallet = PrivateKeySigner::random();
        let (keypair, old) = device(&wallet, 10);
        a.publish(old.clone()).unwrap();
        b.publish(old).unwrap();
        let newer = record(&wallet, &keypair, 20);
        b.publish(newer.clone()).unwrap();

        let (_, need, _) = reconcile(&mut a, &mut b);
        assert_eq!(need, vec![newer.clone()]);
        a.publish(need[0].clone()).unwrap();
        assert_eq!(a.lookup(wallet.address()), vec![newer]);
    }
}
