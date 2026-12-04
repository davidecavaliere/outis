//! Anonymous-sender public-key encryption to one device.
//!
//! A fresh X25519 key per message, ECDH with the recipient's device key,
//! HKDF-SHA256 to a ChaCha20-Poly1305 key. A relay holding an envelope sees
//! only an ephemeral public key and ciphertext. Who sent it is proven inside,
//! by the signed `Letter`, never on the outside.
//!
//! No forward secrecy: a stolen device key opens every envelope ever sealed
//! to it. The double ratchet replaces this for established conversations.

use alloy_primitives::Bytes;
use anyhow::{Result, anyhow, ensure};
use chacha20poly1305::aead::{Aead, AeadCore, KeyInit, OsRng};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use x25519_dalek::{EphemeralSecret, PublicKey, StaticSecret};

const INFO: &[u8] = b"outis/seal/v0";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    pub ephemeral: Bytes,
    pub nonce: Bytes,
    pub ciphertext: Bytes,
}

pub fn seal(recipient: &[u8; 32], plaintext: &[u8]) -> Result<Envelope> {
    let recipient = PublicKey::from(*recipient);
    let ephemeral = EphemeralSecret::random_from_rng(OsRng);
    let ephemeral_public = PublicKey::from(&ephemeral);
    let shared = ephemeral.diffie_hellman(&recipient);
    ensure!(shared.was_contributory(), "recipient key is a low-order point");

    let cipher = cipher(shared.as_bytes(), &ephemeral_public, &recipient);
    let nonce = ChaCha20Poly1305::generate_nonce(&mut OsRng);
    let ciphertext = cipher.encrypt(&nonce, plaintext).map_err(|_| anyhow!("encryption failed"))?;

    Ok(Envelope {
        ephemeral: Bytes::from(ephemeral_public.as_bytes().to_vec()),
        nonce: Bytes::from(nonce.to_vec()),
        ciphertext: Bytes::from(ciphertext),
    })
}

pub fn open(secret: &StaticSecret, envelope: &Envelope) -> Result<Vec<u8>> {
    let ephemeral: [u8; 32] = envelope
        .ephemeral
        .as_ref()
        .try_into()
        .map_err(|_| anyhow!("ephemeral key is not 32 bytes"))?;
    let nonce: [u8; 12] =
        envelope.nonce.as_ref().try_into().map_err(|_| anyhow!("nonce is not 12 bytes"))?;

    let ephemeral = PublicKey::from(ephemeral);
    let shared = secret.diffie_hellman(&ephemeral);
    ensure!(shared.was_contributory(), "ephemeral key is a low-order point");

    cipher(shared.as_bytes(), &ephemeral, &PublicKey::from(secret))
        .decrypt(&Nonce::from(nonce), envelope.ciphertext.as_ref())
        .map_err(|_| anyhow!("envelope does not decrypt with this device's key"))
}

/// Both public keys go into the salt, binding the key to this exact pair.
fn cipher(shared: &[u8; 32], ephemeral: &PublicKey, recipient: &PublicKey) -> ChaCha20Poly1305 {
    let mut salt = [0u8; 64];
    salt[..32].copy_from_slice(ephemeral.as_bytes());
    salt[32..].copy_from_slice(recipient.as_bytes());
    let mut key = [0u8; 32];
    Hkdf::<Sha256>::new(Some(&salt), shared)
        .expand(INFO, &mut key)
        .expect("32 bytes is a valid HKDF-SHA256 output length");
    ChaCha20Poly1305::new(&Key::from(key))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device() -> (StaticSecret, [u8; 32]) {
        let secret = StaticSecret::random_from_rng(OsRng);
        let public = PublicKey::from(&secret).to_bytes();
        (secret, public)
    }

    #[test]
    fn round_trips() {
        let (secret, public) = device();
        let envelope = seal(&public, b"hello nobody").unwrap();
        assert_eq!(open(&secret, &envelope).unwrap(), b"hello nobody");
    }

    #[test]
    fn another_device_cannot_open() {
        let (_, public) = device();
        let (other, _) = device();
        assert!(open(&other, &seal(&public, b"x").unwrap()).is_err());
    }

    #[test]
    fn tampering_is_detected() {
        let (secret, public) = device();
        let mut envelope = seal(&public, b"hello").unwrap();
        let mut bytes = envelope.ciphertext.to_vec();
        bytes[0] ^= 1;
        envelope.ciphertext = Bytes::from(bytes);
        assert!(open(&secret, &envelope).is_err());
    }

    #[test]
    fn rejects_low_order_recipient() {
        assert!(seal(&[0; 32], b"x").is_err());
    }
}
