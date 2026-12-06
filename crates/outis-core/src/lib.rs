//! Outis core: identity, encryption and wire types shared by peers and relays.
//!
//! Every machine is a peer with its own libp2p key and X25519 encryption key,
//! generated locally and never leaving the machine. A wallet makes it
//! *someone*: the wallet signs, once per device, an EIP-191 statement that
//! this PeerId and this encryption key act for its address. Any peer checks
//! that by recovering the signer, so no server is involved and no wallet
//! prompt ever happens per message.
//!
//! A lost device costs nothing: sign a delegation for the new one.

mod delegation;
#[cfg(unix)]
mod profile;
mod ratchet;
mod record;
mod seal;
mod signed;
#[cfg(test)]
mod testing;
pub mod wire;

use web_time::{SystemTime, UNIX_EPOCH};

pub use alloy_primitives::{Address, Bytes};
pub use delegation::{Delegation, DelegationRequest};
#[cfg(unix)]
pub use profile::{Profile, load_or_create_keypair};
#[cfg(unix)]
pub use ratchet::FileStore;
pub use ratchet::{Opened, Ratchet, RatchetKeys, RatchetStore};
pub use record::{InboxRecord, now_millis};
pub use seal::{Envelope, open, seal};
pub use x25519_dalek::StaticSecret;

/// A fresh device encryption key.
pub fn generate_encryption_secret() -> StaticSecret {
    StaticSecret::random_from_rng(chacha20poly1305::aead::OsRng)
}

pub(crate) fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or_default()
}
