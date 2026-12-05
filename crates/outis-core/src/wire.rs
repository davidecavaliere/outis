//! What crosses the network.

use alloy_primitives::{Address, Bytes};
use anyhow::{Context, Result, ensure};
use libp2p::identity::Keypair;
use libp2p::{PeerId, StreamProtocol};
use serde::{Deserialize, Serialize};

use crate::{Delegation, Envelope, InboxRecord, now, signed};

/// Peer ↔ peer: one sealed letter per request.
pub const DIRECT_PROTOCOL: StreamProtocol = StreamProtocol::new("/outis/direct/0.1.0");
/// Peer → relay: directory and mailbox.
pub const RELAY_PROTOCOL: StreamProtocol = StreamProtocol::new("/outis/relay/0.1.0");

const LETTER_DOMAIN: &str = "outis/letter/v0";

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

/// The plaintext inside an `Envelope`. Signed by the sender's device key and
/// addressed to one device, so a letter lifted from one mailbox cannot be
/// replayed to another device as if freshly sent to it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Letter {
    pub id: String,
    pub from: Delegation,
    pub to: String,
    pub body: Body,
    pub sent_at: u64,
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
}

impl Letter {
    pub fn write(
        keypair: &Keypair,
        from: Delegation,
        to: PeerId,
        id: String,
        body: Body,
    ) -> Result<Self> {
        let to = to.to_string();
        let sent_at = now();
        let signature = signed::sign(
            keypair,
            LETTER_DOMAIN,
            &SignedLetter { id: &id, from: &from, to: &to, body: &body, sent_at },
        )?;
        Ok(Self {
            id,
            from,
            to,
            body,
            sent_at,
            public_key: Bytes::from(keypair.public().encode_protobuf()),
            signature,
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
    /// Leave an envelope in a device's mailbox.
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

/// Relay ↔ relay: the shared directory. Relays mesh with every relay they
/// know of and copy inbox records to each other, so a lookup on any relay
/// finds a device registered on another. Messages never travel this way.
///
/// Catching up uses negentropy range-based set reconciliation: the two relays
/// compare fingerprints of ranges of their records and narrow down to the
/// ones that differ, so a relay already in sync costs one round trip and a
/// relay behind by a few records receives only those.
pub const FEDERATION_PROTOCOL: StreamProtocol = StreamProtocol::new("/outis/federation/0.2.0");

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
        let letter = Letter::write(&keypair, from, to, new_message_id(), body).unwrap();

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
            Letter::write(&keypair, from.clone(), to, new_message_id(), text("hi")).unwrap();
        let (address, device) = letter.verify_for(&to).unwrap();
        assert_eq!(address, from.address());
        assert_eq!(device, keypair.public().to_peer_id());
    }

    #[test]
    fn rejects_delivery_to_another_device() {
        let (keypair, from) = delegated();
        let to = peer_keypair().public().to_peer_id();
        let letter = Letter::write(&keypair, from, to, new_message_id(), text("hi")).unwrap();
        assert!(letter.verify_for(&peer_keypair().public().to_peer_id()).is_err());
    }

    #[test]
    fn rejects_edited_text() {
        let (keypair, from) = delegated();
        let to = peer_keypair().public().to_peer_id();
        let mut letter =
            Letter::write(&keypair, from, to, new_message_id(), text("pay 1")).unwrap();
        letter.body = text("pay 1000");
        assert!(letter.verify_for(&to).is_err());
    }

    #[test]
    fn rejects_a_stolen_delegation() {
        // Someone holding Alice's public delegation but not her device key.
        let (_, alice) = delegated();
        let to = peer_keypair().public().to_peer_id();
        let letter =
            Letter::write(&peer_keypair(), alice, to, new_message_id(), text("it's me")).unwrap();
        assert!(letter.verify_for(&to).is_err());
    }

    #[test]
    fn survives_seal_and_open() {
        let (keypair, from) = delegated();
        let secret = StaticSecret::random_from_rng(chacha20poly1305::aead::OsRng);
        let public = x25519_dalek::PublicKey::from(&secret).to_bytes();
        let to = peer_keypair().public().to_peer_id();

        let letter = Letter::write(&keypair, from, to, new_message_id(), text("sealed")).unwrap();
        let envelope = crate::seal(&public, &letter.to_bytes().unwrap()).unwrap();
        let opened = Letter::from_bytes(&crate::open(&secret, &envelope).unwrap()).unwrap();
        assert_eq!(opened.body, text("sealed"));
        assert!(opened.verify_for(&to).is_ok());
    }

    use crate::StaticSecret;
}
