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

/// The plaintext inside an `Envelope`. Signed by the sender's device key and
/// addressed to one device, so a letter lifted from one mailbox cannot be
/// replayed to another device as if freshly sent to it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Letter {
    pub from: Delegation,
    pub to: String,
    pub text: String,
    pub sent_at: u64,
    pub public_key: Bytes,
    pub signature: Bytes,
}

#[derive(Serialize)]
struct SignedLetter<'a> {
    from: &'a Delegation,
    to: &'a str,
    text: &'a str,
    sent_at: u64,
}

impl Letter {
    pub fn write(keypair: &Keypair, from: Delegation, to: PeerId, text: String) -> Result<Self> {
        let to = to.to_string();
        let sent_at = now();
        let signature = signed::sign(
            keypair,
            LETTER_DOMAIN,
            &SignedLetter { from: &from, to: &to, text: &text, sent_at },
        )?;
        Ok(Self {
            from,
            to,
            text,
            sent_at,
            public_key: Bytes::from(keypair.public().encode_protobuf()),
            signature,
        })
    }

    /// Checks the letter is addressed to `me`, signed by the device its
    /// delegation names, and that the delegation is the wallet's. Returns the
    /// sender's address and device.
    pub fn verify_for(&self, me: &PeerId) -> Result<(Address, PeerId)> {
        ensure!(self.to == me.to_string(), "letter is addressed to {}, not to this device", self.to);
        self.from.verify()?;
        let sender = self.from.peer_id()?;
        signed::verify(
            &self.public_key,
            &sender,
            LETTER_DOMAIN,
            &SignedLetter { from: &self.from, to: &self.to, text: &self.text, sent_at: self.sent_at },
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{delegated, peer_keypair};

    #[test]
    fn verifies_for_its_recipient() {
        let (keypair, from) = delegated();
        let to = peer_keypair().public().to_peer_id();
        let letter = Letter::write(&keypair, from.clone(), to, "hi".into()).unwrap();
        let (address, device) = letter.verify_for(&to).unwrap();
        assert_eq!(address, from.address());
        assert_eq!(device, keypair.public().to_peer_id());
    }

    #[test]
    fn rejects_delivery_to_another_device() {
        let (keypair, from) = delegated();
        let to = peer_keypair().public().to_peer_id();
        let letter = Letter::write(&keypair, from, to, "hi".into()).unwrap();
        assert!(letter.verify_for(&peer_keypair().public().to_peer_id()).is_err());
    }

    #[test]
    fn rejects_edited_text() {
        let (keypair, from) = delegated();
        let to = peer_keypair().public().to_peer_id();
        let mut letter = Letter::write(&keypair, from, to, "pay 1".into()).unwrap();
        letter.text = "pay 1000".into();
        assert!(letter.verify_for(&to).is_err());
    }

    #[test]
    fn rejects_a_stolen_delegation() {
        // Someone holding Alice's public delegation but not her device key.
        let (_, alice) = delegated();
        let to = peer_keypair().public().to_peer_id();
        let letter = Letter::write(&peer_keypair(), alice, to, "it's me".into()).unwrap();
        assert!(letter.verify_for(&to).is_err());
    }

    #[test]
    fn survives_seal_and_open() {
        let (keypair, from) = delegated();
        let secret = StaticSecret::random_from_rng(chacha20poly1305::aead::OsRng);
        let public = x25519_dalek::PublicKey::from(&secret).to_bytes();
        let to = peer_keypair().public().to_peer_id();

        let letter = Letter::write(&keypair, from, to, "sealed".into()).unwrap();
        let envelope = crate::seal(&public, &letter.to_bytes().unwrap()).unwrap();
        let opened = Letter::from_bytes(&crate::open(&secret, &envelope).unwrap()).unwrap();
        assert_eq!(opened.text, "sealed");
        assert!(opened.verify_for(&to).is_ok());
    }

    use crate::StaticSecret;
}
