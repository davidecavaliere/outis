//! Forward secrecy: a double ratchet per pair of devices.
//!
//! The ratchet is vodozemac's Olm, Matrix's audited implementation, used as
//! it is. Each device has an Olm identity key and a prekey (Olm's fallback
//! key), both published in its inbox record. The first message to a device
//! runs 3DH against them; from then on every message has its own key, and
//! every reply moves the ratchet on, so a key stolen today opens nothing
//! sent before.
//!
//! The Olm message travels inside the anonymous seal, together with the
//! sending device. Olm's own framing names the sender's identity key in the
//! clear, which a relay could look up in the directory; sealed, the relay
//! sees what it saw before.
//!
//! A stolen device key (the seal's) opens the outer layer only: who sent it
//! and an Olm ciphertext.

use std::collections::{HashMap, HashSet};
#[cfg(unix)]
use std::path::{Path, PathBuf};

use alloy_primitives::Bytes;
use anyhow::{Context, Result, anyhow, bail, ensure};
use hkdf::Hkdf;
use libp2p::PeerId;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use vodozemac::Curve25519PublicKey;
use vodozemac::olm::{Account, AccountPickle, OlmMessage, Session, SessionConfig, SessionPickle};
use x25519_dalek::StaticSecret;

use crate::{Envelope, now, seal};

/// A new prekey every week. The previous one keeps working until the next
/// rotation, so a sender holding a record a week old still gets through.
const PREKEY_LIFETIME: u64 = 7 * 24 * 60 * 60;
/// Sessions kept per remote device. Two devices writing to each other for
/// the first time at once each start one; both stay usable.
const SESSIONS_PER_DEVICE: usize = 4;

/// What a device publishes so others can start a session with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RatchetKeys {
    pub identity: Bytes,
    pub prekey: Bytes,
}

impl RatchetKeys {
    fn identity(&self) -> Result<Curve25519PublicKey> {
        Curve25519PublicKey::from_slice(&self.identity).context("invalid ratchet identity key")
    }

    fn prekey(&self) -> Result<Curve25519PublicKey> {
        Curve25519PublicKey::from_slice(&self.prekey).context("invalid ratchet prekey")
    }
}

/// The plaintext of an `Envelope`.
#[derive(Serialize, Deserialize)]
struct Ratcheted {
    /// The sending device, so the right session opens the message. Proven by
    /// the signed letter inside, never trusted on its own.
    from: String,
    kind: usize,
    message: Bytes,
}

/// A message `Ratchet::open` decrypted, before anything about it is kept.
pub struct Opened<'a> {
    /// The device the envelope says it is from.
    pub from: PeerId,
    /// The sender's ratchet identity key; the letter must name the same.
    pub identity: [u8; 32],
    pub plaintext: &'a [u8],
}

struct Remote {
    identity: Curve25519PublicKey,
    session: Session,
}

/// A device's ratchet state, saved after every change: losing it would
/// leave every session's next message unreadable.
pub struct Ratchet {
    store: Box<dyn RatchetStore>,
    key: [u8; 32],
    account: Account,
    prekey_since: u64,
    /// Per remote device, the session to send on first.
    sessions: HashMap<PeerId, Vec<Remote>>,
    /// Every session ever started by a prekey message to us. A prekey
    /// message replayed after its session is gone would otherwise start it
    /// again and be read twice.
    seen: HashSet<String>,
}

#[derive(Serialize, Deserialize)]
struct Stored {
    account: String,
    prekey_since: u64,
    sessions: HashMap<String, Vec<StoredSession>>,
    seen: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct StoredSession {
    identity: String,
    session: String,
}

/// Where the ratchet state lives between runs: a file on a machine, browser
/// storage in a web page. It is written after every message, encrypted.
pub trait RatchetStore: Send {
    fn read(&self) -> Result<Option<String>>;
    fn write(&self, state: &str) -> Result<()>;
}

/// The state in a file, readable by its owner only.
#[cfg(unix)]
pub struct FileStore(pub PathBuf);

/// A path is a file store: `Config::new(…, profile.ratchet_path(), …)`.
#[cfg(unix)]
impl From<PathBuf> for Box<dyn RatchetStore> {
    fn from(path: PathBuf) -> Self {
        Box::new(FileStore(path))
    }
}

#[cfg(unix)]
impl From<&Path> for Box<dyn RatchetStore> {
    fn from(path: &Path) -> Self {
        Box::new(FileStore(path.to_owned()))
    }
}

#[cfg(unix)]
impl RatchetStore for FileStore {
    fn read(&self) -> Result<Option<String>> {
        match std::fs::read_to_string(&self.0) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("reading {}", self.0.display())),
        }
    }

    /// Written aside and renamed: a crash mid-write must not lose the
    /// sessions.
    fn write(&self, state: &str) -> Result<()> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let temp = self.0.with_extension("tmp");
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(&temp)
            .with_context(|| format!("writing {}", temp.display()))?;
        file.write_all(state.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&temp, &self.0).with_context(|| format!("writing {}", self.0.display()))
    }
}

impl Ratchet {
    /// Loads the state in the file at `path`, or starts a new one there.
    #[cfg(unix)]
    pub fn load(path: &Path, secret: &StaticSecret) -> Result<Self> {
        Self::load_from(Box::new(FileStore(path.to_owned())), secret)
    }

    /// Loads the state kept in `store`, or starts a new one there. Pickles are
    /// encrypted with a key derived from the device's encryption secret.
    pub fn load_from(store: Box<dyn RatchetStore>, secret: &StaticSecret) -> Result<Self> {
        let mut key = [0u8; 32];
        Hkdf::<Sha256>::new(None, secret.as_bytes())
            .expand(b"outis/ratchet-pickle/v0", &mut key)
            .expect("32 bytes is a valid HKDF-SHA256 output length");

        let mut ratchet = if let Some(text) = store.read()? {
            Self::parse(store, &text, key)?
        } else {
            let mut account = Account::new();
            account.generate_fallback_key();
            Self {
                store,
                key,
                account,
                prekey_since: now(),
                sessions: HashMap::new(),
                seen: HashSet::new(),
            }
        };
        if now().saturating_sub(ratchet.prekey_since) >= PREKEY_LIFETIME {
            ratchet.account.generate_fallback_key();
            ratchet.prekey_since = now();
        }
        ratchet.save()?;
        Ok(ratchet)
    }

    fn parse(store: Box<dyn RatchetStore>, text: &str, key: [u8; 32]) -> Result<Self> {
        let stored: Stored = serde_json::from_str(text).context("parsing the ratchet state")?;
        let account = Account::from_pickle(
            AccountPickle::from_encrypted(&stored.account, &key)
                .map_err(|e| anyhow!("ratchet account: {e}"))?,
        );
        let mut sessions = HashMap::new();
        for (device, list) in stored.sessions {
            let device: PeerId = device.parse().context("ratchet state names an invalid device")?;
            let list = list
                .into_iter()
                .map(|s| {
                    Ok(Remote {
                        identity: Curve25519PublicKey::from_base64(&s.identity)?,
                        session: Session::from_pickle(
                            SessionPickle::from_encrypted(&s.session, &key)
                                .map_err(|e| anyhow!("{e}"))?,
                        ),
                    })
                })
                .collect::<Result<Vec<_>>>()
                .with_context(|| format!("ratchet session with {device}"))?;
            sessions.insert(device, list);
        }
        Ok(Self {
            store,
            key,
            account,
            prekey_since: stored.prekey_since,
            sessions,
            seen: stored.seen.into_iter().collect(),
        })
    }

    fn save(&self) -> Result<()> {
        let stored = Stored {
            account: self.account.pickle().encrypt(&self.key),
            prekey_since: self.prekey_since,
            sessions: self
                .sessions
                .iter()
                .map(|(device, list)| {
                    let list = list
                        .iter()
                        .map(|r| StoredSession {
                            identity: r.identity.to_base64(),
                            session: r.session.pickle().encrypt(&self.key),
                        })
                        .collect();
                    (device.to_string(), list)
                })
                .collect(),
            seen: self.seen.iter().cloned().collect(),
        };
        self.store.write(&serde_json::to_string(&stored)?)
    }

    /// This device's keys, for its inbox record.
    pub fn keys(&self) -> RatchetKeys {
        let prekey = self
            .account
            .fallback_key()
            .into_values()
            .next()
            .expect("a prekey is generated on creation and never marked published");
        RatchetKeys {
            identity: Bytes::from(self.account.curve25519_key().to_vec()),
            prekey: Bytes::from(prekey.to_vec()),
        }
    }

    /// Encrypts `plaintext` for `to` on its current session, starting one
    /// from its published keys if there is none for them, and seals it to
    /// its encryption key.
    pub fn seal(
        &mut self,
        me: PeerId,
        to: PeerId,
        encryption_key: &[u8; 32],
        keys: &RatchetKeys,
        plaintext: &[u8],
    ) -> Result<Envelope> {
        let identity = keys.identity()?;
        let list = self.sessions.entry(to).or_default();
        // A device that lost its state publishes a new identity: sessions
        // with the old one would only produce mail it cannot read.
        list.retain(|r| r.identity == identity);
        if list.is_empty() {
            let session = self
                .account
                .create_outbound_session(SessionConfig::version_1(), identity, keys.prekey()?)
                .context("cannot start a session")?;
            list.push(Remote { identity, session });
        }
        let (kind, message) = list[0].session.encrypt(plaintext)?.to_parts();
        self.save()?;

        let ratcheted = Ratcheted { from: me.to_string(), kind, message: Bytes::from(message) };
        seal(encryption_key, &serde_json::to_vec(&ratcheted)?)
    }

    /// Opens an envelope and hands the plaintext to `check`, which must prove
    /// it comes from the device and identity key it claims. Only then is
    /// anything kept: a session started by the message, or the session it
    /// opened moving to the front.
    pub fn open<T>(
        &mut self,
        secret: &StaticSecret,
        envelope: &Envelope,
        check: impl FnOnce(Opened<'_>) -> Result<T>,
    ) -> Result<T> {
        let ratcheted: Ratcheted = serde_json::from_slice(&crate::open(secret, envelope)?)
            .context("not a ratchet message")?;
        let from: PeerId = ratcheted.from.parse().context("invalid sending device")?;
        let message = OlmMessage::from_parts(ratcheted.kind, &ratcheted.message)
            .map_err(|e| anyhow!("invalid ratchet message: {e}"))?;
        let list = self.sessions.entry(from).or_default();

        // A known session first: a normal message, or a prekey message on a
        // session already started (the sender keeps sending prekey messages
        // until it hears back).
        let known = match &message {
            OlmMessage::PreKey(m) => list
                .iter()
                .position(|r| r.session.session_id() == m.session_id())
                .into_iter()
                .collect(),
            OlmMessage::Normal(_) => (0..list.len()).collect::<Vec<_>>(),
        };
        for index in known {
            if let Ok(plaintext) = list[index].session.decrypt(&message) {
                let identity = list[index].identity.to_bytes();
                // The session's keys moved on whatever `check` says: save.
                let checked = check(Opened { from, identity, plaintext: &plaintext });
                let remote = list.remove(index);
                list.insert(0, remote);
                self.save()?;
                return checked;
            }
        }

        let OlmMessage::PreKey(prekey) = message else {
            bail!(
                "no session with {from} opens this message: already read, or its session is lost"
            );
        };
        let session_id = prekey.session_id();
        ensure!(!self.seen.contains(&session_id), "replayed message from {from}");
        let identity = prekey.identity_key();
        let created = self
            .account
            .create_inbound_session(SessionConfig::version_1(), identity, &prekey)
            .context("cannot start the session this message opens")?;
        let checked =
            check(Opened { from, identity: identity.to_bytes(), plaintext: &created.plaintext })?;

        let list = self.sessions.entry(from).or_default();
        list.retain(|r| r.identity == identity);
        list.insert(0, Remote { identity, session: created.session });
        list.truncate(SESSIONS_PER_DEVICE);
        self.seen.insert(session_id);
        self.save()?;
        Ok(checked)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generate_encryption_secret;
    use crate::testing::peer_keypair;

    struct Device {
        id: PeerId,
        secret: StaticSecret,
        ratchet: Ratchet,
        _dir: tempfile::TempDir,
    }

    impl Device {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let secret = generate_encryption_secret();
            let ratchet = Ratchet::load(&dir.path().join("ratchet.json"), &secret).unwrap();
            Self { id: peer_keypair().public().to_peer_id(), secret, ratchet, _dir: dir }
        }

        fn reload(&mut self) {
            self.ratchet =
                Ratchet::load(&self._dir.path().join("ratchet.json"), &self.secret).unwrap();
        }

        fn public(&self) -> [u8; 32] {
            x25519_dalek::PublicKey::from(&self.secret).to_bytes()
        }

        fn send(&mut self, to: &Device, text: &str) -> Envelope {
            let keys = to.ratchet.keys();
            self.ratchet.seal(self.id, to.id, &to.public(), &keys, text.as_bytes()).unwrap()
        }

        fn read(&mut self, envelope: &Envelope) -> Result<String> {
            self.ratchet
                .open(&self.secret, envelope, |o| Ok(String::from_utf8(o.plaintext.to_vec())?))
        }
    }

    #[test]
    fn a_conversation_round_trips() {
        let (mut alice, mut bob) = (Device::new(), Device::new());
        for round in 0..3 {
            let envelope = alice.send(&bob, &format!("hi {round}"));
            assert_eq!(bob.read(&envelope).unwrap(), format!("hi {round}"));
            let envelope = bob.send(&alice, &format!("hello {round}"));
            assert_eq!(alice.read(&envelope).unwrap(), format!("hello {round}"));
        }
    }

    #[test]
    fn a_message_is_read_once() {
        let (mut alice, mut bob) = (Device::new(), Device::new());
        let first = alice.send(&bob, "prekey");
        bob.read(&first).unwrap();
        assert!(bob.read(&first).is_err(), "replayed prekey message");
        alice.read(&bob.send(&alice, "reply")).unwrap();
        let normal = alice.send(&bob, "normal");
        bob.read(&normal).unwrap();
        assert!(bob.read(&normal).is_err(), "replayed normal message");
    }

    #[test]
    fn a_replayed_prekey_message_does_not_restart_a_dropped_session() {
        let (mut alice, mut bob) = (Device::new(), Device::new());
        let first = alice.send(&bob, "x");
        bob.read(&first).unwrap();
        bob.ratchet.sessions.clear();
        assert!(bob.read(&first).is_err());
    }

    #[test]
    fn mail_arriving_out_of_order_is_read() {
        let (mut alice, mut bob) = (Device::new(), Device::new());
        let one = alice.send(&bob, "one");
        let two = alice.send(&bob, "two");
        assert_eq!(bob.read(&two).unwrap(), "two");
        assert_eq!(bob.read(&one).unwrap(), "one");
    }

    #[test]
    fn both_sides_starting_at_once_still_talk() {
        let (mut alice, mut bob) = (Device::new(), Device::new());
        let from_alice = alice.send(&bob, "a");
        let from_bob = bob.send(&alice, "b");
        assert_eq!(bob.read(&from_alice).unwrap(), "a");
        assert_eq!(alice.read(&from_bob).unwrap(), "b");
        for _ in 0..3 {
            assert_eq!(bob.read(&alice.send(&bob, "x")).unwrap(), "x");
            assert_eq!(alice.read(&bob.send(&alice, "y")).unwrap(), "y");
        }
    }

    #[test]
    fn sessions_survive_a_restart() {
        let (mut alice, mut bob) = (Device::new(), Device::new());
        bob.read(&alice.send(&bob, "a")).unwrap();
        alice.read(&bob.send(&alice, "b")).unwrap();
        alice.reload();
        bob.reload();
        assert_eq!(bob.read(&alice.send(&bob, "after")).unwrap(), "after");
        assert_eq!(alice.read(&bob.send(&alice, "back")).unwrap(), "back");
    }

    #[test]
    fn a_device_that_lost_its_state_is_reached_again() {
        let (mut alice, mut bob) = (Device::new(), Device::new());
        bob.read(&alice.send(&bob, "a")).unwrap();
        alice.read(&bob.send(&alice, "b")).unwrap();
        // Same device, state gone: a new identity in its next record.
        let dir = tempfile::tempdir().unwrap();
        bob.ratchet = Ratchet::load(&dir.path().join("ratchet.json"), &bob.secret).unwrap();
        assert_eq!(bob.read(&alice.send(&bob, "again")).unwrap(), "again");
    }

    #[test]
    fn nothing_is_kept_when_the_check_fails() {
        let (mut alice, mut bob) = (Device::new(), Device::new());
        let envelope = alice.send(&bob, "forged");
        assert!(
            bob.ratchet
                .open(&bob.secret, &envelope, |_| -> Result<()> { bail!("bad letter") })
                .is_err()
        );
        assert!(bob.ratchet.sessions.get(&alice.id).is_none_or(Vec::is_empty));
        assert_eq!(bob.read(&envelope).unwrap(), "forged");
    }

    #[test]
    fn the_state_on_disk_holds_no_key_in_the_clear() {
        let alice = Device::new();
        let text = std::fs::read_to_string(alice._dir.path().join("ratchet.json")).unwrap();
        let stored: Stored = serde_json::from_str(&text).unwrap();
        assert!(AccountPickle::from_encrypted(&stored.account, &[0; 32]).is_err());
    }
}
