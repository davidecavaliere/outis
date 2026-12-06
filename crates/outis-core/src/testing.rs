//! Fixtures shared by this crate's unit tests.

use alloy_primitives::Bytes;
use alloy_signer::SignerSync;
use alloy_signer_local::PrivateKeySigner;
use libp2p::identity::Keypair;

use crate::{Delegation, DelegationRequest};

pub fn peer_keypair() -> Keypair {
    Keypair::generate_ed25519()
}

/// A fresh device and a fresh wallet's delegation for it.
pub fn delegated() -> (Keypair, Delegation) {
    let keypair = peer_keypair();
    let wallet = PrivateKeySigner::random();
    let request = DelegationRequest::new(wallet.address(), keypair.public().to_peer_id(), [9; 32]);
    let signature = wallet.sign_message_sync(request.message().as_bytes()).unwrap();
    let delegation = request.complete(Bytes::from(signature.as_bytes().to_vec())).unwrap();
    (keypair, delegation)
}

/// Ratchet keys for records whose ratchet nobody uses.
pub fn keys() -> crate::RatchetKeys {
    crate::RatchetKeys { identity: Bytes::from([1u8; 32]), prekey: Bytes::from([2u8; 32]) }
}
