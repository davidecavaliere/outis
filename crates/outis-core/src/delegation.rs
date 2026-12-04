use alloy_primitives::{Address, Bytes, Signature};
use anyhow::{Context, Result, ensure};
use libp2p::PeerId;
use serde::{Deserialize, Serialize};

use crate::now;

/// What the wallet is asked to sign, before it has signed it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegationRequest {
    pub address: Address,
    pub peer_id: String,
    /// The device's X25519 public key: what senders encrypt to. Covered by
    /// the wallet's signature, so a relay cannot swap in its own.
    pub encryption_key: Bytes,
    pub issued_at: u64,
}

impl DelegationRequest {
    pub fn new(address: Address, peer_id: PeerId, encryption_key: [u8; 32]) -> Self {
        Self {
            address,
            peer_id: peer_id.to_string(),
            encryption_key: Bytes::from(encryption_key.to_vec()),
            issued_at: now(),
        }
    }

    /// The exact text the wallet signs with `personal_sign` (EIP-191).
    /// Rebuilt from the fields on every verification, so tampering with any
    /// field changes the recovered signer.
    pub fn message(&self) -> String {
        format!(
            "Outis device delegation\n\
             \n\
             I authorise this device to send and receive messages for my address.\n\
             \n\
             Address: {}\n\
             Device: {}\n\
             Encryption Key: {}\n\
             Issued At: {}",
            self.address, self.peer_id, self.encryption_key, self.issued_at
        )
    }

    /// Attaches a wallet's signature, refusing one that does not recover to
    /// the requested address.
    pub fn complete(self, signature: Bytes) -> Result<Delegation> {
        let delegation = Delegation { request: self, signature };
        delegation.verify()?;
        Ok(delegation)
    }
}

/// A wallet's signed statement that a PeerId acts for its address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delegation {
    #[serde(flatten)]
    pub request: DelegationRequest,
    pub signature: Bytes,
}

impl Delegation {
    pub fn address(&self) -> Address {
        self.request.address
    }

    pub fn peer_id(&self) -> Result<PeerId> {
        self.request.peer_id.parse().context("delegation names an invalid PeerId")
    }

    pub fn encryption_key(&self) -> Result<[u8; 32]> {
        self.request
            .encryption_key
            .as_ref()
            .try_into()
            .context("delegation's encryption key is not 32 bytes")
    }

    /// Checks the signature recovers to the claimed address.
    pub fn verify(&self) -> Result<()> {
        let signature = Signature::try_from(self.signature.as_ref())
            .context("signature is not a 65-byte secp256k1 signature")?;
        let signer = signature
            .recover_address_from_msg(self.request.message())
            .context("cannot recover a signer from the signature")?;
        ensure!(
            signer == self.request.address,
            "delegation is signed by {signer}, not by the address it claims ({})",
            self.request.address
        );
        Ok(())
    }

    /// Checks the delegation is valid *and* names `peer` — the check to run on
    /// anything received from the network, where `peer` is the PeerId Noise
    /// authenticated for the connection.
    pub fn verify_for(&self, peer: &PeerId) -> Result<Address> {
        ensure!(
            self.request.peer_id == peer.to_string(),
            "delegation is for device {}, but arrived from {peer}",
            self.request.peer_id
        );
        self.verify()?;
        Ok(self.request.address)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy_signer::SignerSync;
    use alloy_signer_local::PrivateKeySigner;
    use libp2p::identity::Keypair;

    fn signed(wallet: &PrivateKeySigner, peer: PeerId) -> Delegation {
        let request = DelegationRequest::new(wallet.address(), peer, [7; 32]);
        let signature = wallet.sign_message_sync(request.message().as_bytes()).unwrap();
        request.complete(Bytes::from(signature.as_bytes().to_vec())).unwrap()
    }

    fn peer() -> PeerId {
        Keypair::generate_ed25519().public().to_peer_id()
    }

    #[test]
    fn verifies_for_the_delegated_peer() {
        let wallet = PrivateKeySigner::random();
        let device = peer();
        let delegation = signed(&wallet, device);
        assert_eq!(delegation.verify_for(&device).unwrap(), wallet.address());
    }

    #[test]
    fn rejects_a_delegation_replayed_by_another_peer() {
        let delegation = signed(&PrivateKeySigner::random(), peer());
        assert!(delegation.verify_for(&peer()).is_err());
    }

    #[test]
    fn rejects_a_signature_by_another_wallet() {
        let victim = PrivateKeySigner::random();
        let attacker = PrivateKeySigner::random();
        let device = peer();
        let request = DelegationRequest::new(victim.address(), device, [7; 32]);
        let forged = attacker.sign_message_sync(request.message().as_bytes()).unwrap();
        assert!(request.complete(Bytes::from(forged.as_bytes().to_vec())).is_err());
    }

    #[test]
    fn rejects_tampered_fields() {
        let device = peer();
        let mut delegation = signed(&PrivateKeySigner::random(), device);
        delegation.request.issued_at += 1;
        assert!(delegation.verify_for(&device).is_err());
    }

    #[test]
    fn survives_a_json_round_trip() {
        let device = peer();
        let delegation = signed(&PrivateKeySigner::random(), device);
        let json = serde_json::to_string(&delegation).unwrap();
        let back: Delegation = serde_json::from_str(&json).unwrap();
        assert!(back.verify_for(&device).is_ok());
    }
}
