//! What crosses the network.

use alloy_primitives::{Address, Bytes};
use anyhow::{Context, Result, ensure};
use libp2p::identity::Keypair;
use libp2p::{PeerId, StreamProtocol};
use serde::{Deserialize, Serialize};

use crate::{Delegation, Envelope, InboxRecord, Ratchet, StaticSecret, now, signed};

/// Peer ↔ peer: one sealed letter per request.
pub const DIRECT_PROTOCOL: StreamProtocol = StreamProtocol::new("/outis/direct/0.2.0");
/// Peer → relay: directory and mailbox.
pub const RELAY_PROTOCOL: StreamProtocol = StreamProtocol::new("/outis/relay/0.3.0");
/// Relay → peer: mail a relay held for a device, pushed when the device
/// comes online somewhere.
pub const PUSH_PROTOCOL: StreamProtocol = StreamProtocol::new("/outis/push/0.1.0");

const LETTER_DOMAIN: &str = "outis/letter/v1";

/// A message id: 16 random bytes, hex. The same on every device's copy of a
/// message, so receipts from any of them name it.
pub fn new_message_id() -> String {
    use chacha20poly1305::aead::rand_core::RngCore;
    let mut bytes = [0u8; 16];
    chacha20poly1305::aead::OsRng.fill_bytes(&mut bytes);
    alloy_primitives::hex::encode(bytes)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptKind {
    /// The letter reached the device. Sent for mailbox letters; a direct
    /// letter's ack already says so.
    Delivered,
    /// The device's user saw it.
    Read,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Body {
    Text(String),
    /// About a letter this device received; `of` is that letter's id.
    Receipt {
        of: String,
        kind: ReceiptKind,
    },
    /// A message this wallet sent from another of its devices, so every
    /// device shows the whole conversation. Only valid between devices of
    /// the same address; carries the original message's id.
    Copy {
        to: Address,
        text: String,
    },
}

/// The plaintext inside a ratchet message. Signed by the sender's device key
/// and addressed to one device, so a letter lifted from one mailbox cannot be
/// replayed to another device as if freshly sent to it. It names the
/// sender's ratchet identity key, so a session opened by someone else's
/// key cannot pass a letter off as the device's.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Letter {
    pub id: String,
    pub from: Delegation,
    pub to: String,
    pub body: Body,
    pub sent_at: u64,
    pub ratchet_key: Bytes,
    pub public_key: Bytes,
    pub signature: Bytes,
}

#[derive(Serialize)]
struct SignedLetter<'a> {
    id: &'a str,
    from: &'a Delegation,
    to: &'a str,
    body: &'a Body,
    sent_at: u64,
    ratchet_key: &'a Bytes,
}

impl Letter {
    pub fn write(
        keypair: &Keypair,
        from: Delegation,
        to: PeerId,
        id: String,
        body: Body,
        ratchet_key: Bytes,
    ) -> Result<Self> {
        let to = to.to_string();
        let sent_at = now();
        let signature = signed::sign(
            keypair,
            LETTER_DOMAIN,
            &SignedLetter {
                id: &id,
                from: &from,
                to: &to,
                body: &body,
                sent_at,
                ratchet_key: &ratchet_key,
            },
        )?;
        Ok(Self {
            id,
            from,
            to,
            body,
            sent_at,
            ratchet_key,
            public_key: Bytes::from(keypair.public().encode_protobuf()),
            signature,
        })
    }

    /// Opens an envelope with this device's ratchet and authenticates the
    /// letter inside: addressed to `me`, signed by the device the envelope
    /// says it is from, naming the identity key its session runs on.
    /// Returns the sender's address and device.
    pub fn open(
        ratchet: &mut Ratchet,
        secret: &StaticSecret,
        me: &PeerId,
        envelope: &Envelope,
    ) -> Result<(Address, PeerId, Letter)> {
        ratchet.open(secret, envelope, |opened| {
            let letter = Letter::from_bytes(opened.plaintext)?;
            let (address, device) = letter.verify_for(me)?;
            ensure!(device == opened.from, "letter is signed by {device}, sent as {}", opened.from);
            ensure!(
                letter.ratchet_key.as_ref() == opened.identity,
                "letter names another ratchet key than its session's"
            );
            Ok((address, device, letter))
        })
    }

    /// Checks the letter is addressed to `me`, signed by the device its
    /// delegation names, and that the delegation is the wallet's. Returns the
    /// sender's address and device.
    pub fn verify_for(&self, me: &PeerId) -> Result<(Address, PeerId)> {
        ensure!(
            self.to == me.to_string(),
            "letter is addressed to {}, not to this device",
            self.to
        );
        self.from.verify()?;
        let sender = self.from.peer_id()?;
        signed::verify(
            &self.public_key,
            &sender,
            LETTER_DOMAIN,
            &SignedLetter {
                id: &self.id,
                from: &self.from,
                to: &self.to,
                body: &self.body,
                sent_at: self.sent_at,
                ratchet_key: &self.ratchet_key,
            },
            &self.signature,
        )
        .context("letter")?;
        Ok((self.from.address(), sender))
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(self)?)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        serde_json::from_slice(bytes).context("envelope does not hold a letter")
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Direct {
    pub envelope: Envelope,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct DirectAck {
    pub by: Delegation,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum RelayRequest {
    /// Store or replace a device's inbox record.
    Publish(InboxRecord),
    /// Every known device record for a wallet address.
    Lookup(Address),
    /// Leave an envelope for a device. Taken only from a sender whose own
    /// record names this relay: mail waits on the sender's relay, which
    /// pushes it to the device when it comes online.
    Deposit { to: String, envelope: Envelope },
    /// Drain the requester's own mailbox — the relay answers for the
    /// Noise-authenticated PeerId only, so nobody can read another's.
    Fetch,
    /// Delete delivered mail by id.
    Ack(Vec<String>),
}

#[derive(Debug, Serialize, Deserialize)]
pub enum RelayResponse {
    Ok,
    Records(Vec<InboxRecord>),
    Mail(Vec<Mail>),
    Error(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Mail {
    pub id: String,
    pub envelope: Envelope,
}

/// Held mail, pushed by the relay that kept it.
#[derive(Debug, Serialize, Deserialize)]
pub struct Push {
    pub mail: Vec<Mail>,
}

/// The ids the device took; the relay deletes them.
#[derive(Debug, Serialize, Deserialize)]
pub struct PushAck {
    pub ids: Vec<String>,
}

/// Relay ↔ relay: the shared directory. Relays mesh with every relay they
/// know of and copy inbox records to each other, so a lookup on any relay
/// finds a device registered on another. Mail never travels between relays:
/// a relay holding mail sees the recipient's fresh record and pushes the
/// mail to the device itself.
///
/// Catching up uses negentropy range-based set reconciliation: the two relays
/// compare fingerprints of ranges of their records and narrow down to the
/// ones that differ, so a relay already in sync costs one round trip and a
/// relay behind by a few records receives only those.
pub const FEDERATION_PROTOCOL: StreamProtocol = StreamProtocol::new("/outis/federation/0.3.0");

#[derive(Debug, Serialize, Deserialize)]
pub enum FederationRequest {
    /// A reconciliation round from the relay catching up, with the relay
    /// addresses it knows (each ending in `/p2p/<relay>`).
    Reconcile { relays: Vec<String>, query: Bytes },
    /// Records by id — the SHA-256 of a record's JSON, as reconciliation
    /// names them.
    Get(Vec<Bytes>),
    /// Records the receiver lacks: found by reconciliation, or just changed.
    Records(Vec<InboxRecord>),
}

#[derive(Debug, Serialize, Deserialize)]
pub enum FederationResponse {
    Reconcile { relays: Vec<String>, reply: Bytes },
    Records(Vec<InboxRecord>),
    Ok,
    Error(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{delegated, peer_keypair};

    fn text(s: &str) -> Body {
        Body::Text(s.into())
    }

    #[test]
    fn rejects_a_swapped_id_or_receipt_kind() {
        // A relay or recipient re-labelling which message a receipt is about.
        let (keypair, from) = delegated();
        let to = peer_keypair().public().to_peer_id();
        let body = Body::Receipt { of: new_message_id(), kind: ReceiptKind::Delivered };
        let letter = Letter::write(&keypair, from, to, new_message_id(), body, ratchet()).unwrap();

        let mut other_id = letter.clone();
        other_id.id = new_message_id();
        assert!(other_id.verify_for(&to).is_err());

        let mut upgraded = letter.clone();
        if let Body::Receipt { kind, .. } = &mut upgraded.body {
            *kind = ReceiptKind::Read;
        }
        assert!(upgraded.verify_for(&to).is_err());
        assert!(letter.verify_for(&to).is_ok());
    }

    #[test]
    fn message_ids_are_distinct_hex() {
        let (a, b) = (new_message_id(), new_message_id());
        assert_ne!(a, b);
        assert_eq!(a.len(), 32);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn verifies_for_its_recipient() {
        let (keypair, from) = delegated();
        let to = peer_keypair().public().to_peer_id();
        let letter =
            Letter::write(&keypair, from.clone(), to, new_message_id(), text("hi"), ratchet())
                .unwrap();
        let (address, device) = letter.verify_for(&to).unwrap();
        assert_eq!(address, from.address());
        assert_eq!(device, keypair.public().to_peer_id());
    }

    #[test]
    fn rejects_delivery_to_another_device() {
        let (keypair, from) = delegated();
        let to = peer_keypair().public().to_peer_id();
        let letter =
            Letter::write(&keypair, from, to, new_message_id(), text("hi"), ratchet()).unwrap();
        assert!(letter.verify_for(&peer_keypair().public().to_peer_id()).is_err());
    }

    #[test]
    fn rejects_edited_text() {
        let (keypair, from) = delegated();
        let to = peer_keypair().public().to_peer_id();
        let mut letter =
            Letter::write(&keypair, from, to, new_message_id(), text("pay 1"), ratchet()).unwrap();
        letter.body = text("pay 1000");
        assert!(letter.verify_for(&to).is_err());
    }

    #[test]
    fn rejects_a_stolen_delegation() {
        // Someone holding Alice's public delegation but not her device key.
        let (_, alice) = delegated();
        let to = peer_keypair().public().to_peer_id();
        let letter =
            Letter::write(&peer_keypair(), alice, to, new_message_id(), text("it's me"), ratchet())
                .unwrap();
        assert!(letter.verify_for(&to).is_err());
    }

    fn ratchet() -> Bytes {
        Bytes::from([1u8; 32])
    }

    /// A device as `Letter::open` sees it: keys, delegation, ratchet.
    struct Device {
        keypair: Keypair,
        from: Delegation,
        secret: StaticSecret,
        ratchet: Ratchet,
        _dir: tempfile::TempDir,
    }

    impl Device {
        fn new() -> Self {
            let (keypair, from) = delegated();
            let dir = tempfile::tempdir().unwrap();
            let secret = crate::generate_encryption_secret();
            let ratchet = Ratchet::load(&dir.path().join("ratchet.json"), &secret).unwrap();
            Self { keypair, from, secret, ratchet, _dir: dir }
        }

        fn id(&self) -> PeerId {
            self.keypair.public().to_peer_id()
        }

        fn letter(&self, to: &Device, ratchet_key: Bytes) -> Letter {
            Letter::write(
                &self.keypair,
                self.from.clone(),
                to.id(),
                new_message_id(),
                text("hi"),
                ratchet_key,
            )
            .unwrap()
        }

        fn seal(&mut self, as_from: PeerId, to: &Device, letter: &Letter) -> Envelope {
            let public = x25519_dalek::PublicKey::from(&to.secret).to_bytes();
            let keys = to.ratchet.keys();
            self.ratchet
                .seal(as_from, to.id(), &public, &keys, &letter.to_bytes().unwrap())
                .unwrap()
        }

        fn open(&mut self, envelope: &Envelope) -> Result<(Address, PeerId, Letter)> {
            let me = self.id();
            Letter::open(&mut self.ratchet, &self.secret, &me, envelope)
        }
    }

    #[test]
    fn opens_through_the_ratchet() {
        let (mut alice, mut bob) = (Device::new(), Device::new());
        let letter = alice.letter(&bob, alice.ratchet.keys().identity);
        let envelope = alice.seal(alice.id(), &bob, &letter);
        let (address, device, opened) = bob.open(&envelope).unwrap();
        assert_eq!((address, device), (alice.from.address(), alice.id()));
        assert_eq!(opened.body, text("hi"));
    }

    #[test]
    fn rejects_a_letter_naming_another_ratchet_key() {
        // Mallory's own session, carrying a letter Alice signed for Bob.
        let (alice, mut mallory, mut bob) = (Device::new(), Device::new(), Device::new());
        let letter = alice.letter(&bob, alice.ratchet.keys().identity);
        let envelope = mallory.seal(alice.id(), &bob, &letter);
        assert!(bob.open(&envelope).is_err());
    }

    #[test]
    fn rejects_a_letter_sent_as_another_device() {
        let (mut alice, mut bob) = (Device::new(), Device::new());
        let letter = alice.letter(&bob, alice.ratchet.keys().identity);
        let envelope = alice.seal(peer_keypair().public().to_peer_id(), &bob, &letter);
        assert!(bob.open(&envelope).is_err());
    }
}
