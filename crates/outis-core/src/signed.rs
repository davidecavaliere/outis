//! Device-key signatures over our own structs.
//!
//! The signed bytes are a domain tag plus the struct's JSON. That is
//! canonical here because every signed struct is ours, with fixed field order
//! and no maps; it would not be for arbitrary JSON.

use alloy_primitives::Bytes;
use anyhow::{Context, Result, ensure};
use libp2p::PeerId;
use libp2p::identity::{Keypair, PublicKey};
use serde::Serialize;

pub(crate) fn sign<T: Serialize>(keypair: &Keypair, domain: &str, value: &T) -> Result<Bytes> {
    Ok(Bytes::from(keypair.sign(&bytes(domain, value)?)?))
}

/// Verifies `signature` over `value` by `public_key`, and that the key is the
/// one `expected` (a PeerId taken from a delegation) is derived from.
pub(crate) fn verify<T: Serialize>(
    public_key: &[u8],
    expected: &PeerId,
    domain: &str,
    value: &T,
    signature: &[u8],
) -> Result<()> {
    let key = PublicKey::try_decode_protobuf(public_key).context("invalid device public key")?;
    ensure!(
        key.to_peer_id() == *expected,
        "signed by device {}, not by {expected}",
        key.to_peer_id()
    );
    ensure!(key.verify(&bytes(domain, value)?, signature), "bad device signature");
    Ok(())
}

fn bytes<T: Serialize>(domain: &str, value: &T) -> Result<Vec<u8>> {
    let mut out = format!("{domain}\n").into_bytes();
    serde_json::to_writer(&mut out, value)?;
    Ok(out)
}
