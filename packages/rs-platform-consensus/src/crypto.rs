use dashcore_crypto::dash_pkc::bls::{
    BlsPkShare, BlsPublicKey, BlsScIetf, BlsSecretKey, BlsShareId, BlsSigShare, BlsSignature,
};
use sha2::{Digest, Sha256};

use crate::ConsensusError;

pub(crate) fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

/// Verifies a BLS signature over a 32-byte sign hash, as Tenderdash's `VerifySignatureDigest`:
/// keys and signatures that do not decode, and the point at infinity, do not verify.
pub fn verify_signature(public_key: &[u8], sign_hash: &[u8; 32], signature: &[u8]) -> bool {
    let (Ok(public_key), Ok(signature)) = (
        <&[u8; 48]>::try_from(public_key),
        <&[u8; 96]>::try_from(signature),
    ) else {
        return false;
    };
    let (Ok(public_key), Ok(signature)) = (
        BlsPublicKey::<BlsScIetf>::from_bytes(public_key),
        BlsSignature::<BlsScIetf>::from_bytes(signature),
    ) else {
        return false;
    };
    public_key.verify_digest(sign_hash, &signature).is_ok()
}

/// Recovers a quorum's signature from its members' shares, each with its member's proTxHash as
/// Dash Core prints it. A single share is the quorum's signature.
pub fn recover_threshold_signature(
    shares: &[([u8; 32], [u8; 96])],
) -> Result<[u8; 96], ConsensusError> {
    if let [(_, signature)] = shares {
        return Ok(*signature);
    }
    let failed = |_| ConsensusError::Signature("threshold share");
    let shares = shares
        .iter()
        .map(|(pro_tx_hash, signature)| {
            Ok(BlsSigShare::new(
                share_id(pro_tx_hash),
                BlsSignature::<BlsScIetf>::from_bytes(signature).map_err(failed)?,
            ))
        })
        .collect::<Result<Vec<_>, ConsensusError>>()?;
    let shares: Vec<_> = shares.iter().collect();
    BlsSignature::recover_shares(&shares)
        .map(|signature| signature.to_bytes())
        .map_err(failed)
}

/// Recovers a quorum's public key from all its members' shares, as
/// [`recover_threshold_signature`] recovers a signature.
pub(crate) fn recover_threshold_public_key(
    shares: &[([u8; 32], [u8; 48])],
) -> Result<[u8; 48], ConsensusError> {
    if let [(_, key)] = shares {
        return Ok(*key);
    }
    let failed = |_| ConsensusError::malformed("validator set", "an invalid public key share");
    let shares = shares
        .iter()
        .map(|(pro_tx_hash, key)| {
            Ok(BlsPkShare::new(
                share_id(pro_tx_hash),
                BlsPublicKey::<BlsScIetf>::from_bytes(key).map_err(failed)?,
            ))
        })
        .collect::<Result<Vec<_>, ConsensusError>>()?;
    let shares: Vec<_> = shares.iter().collect();
    BlsPublicKey::recover_shares(&shares)
        .map(|key| key.to_bytes())
        .map_err(failed)
}

/// The curve reads a member's ID in the reverse of the order Dash Core prints the proTxHash in.
fn share_id(pro_tx_hash: &[u8; 32]) -> BlsShareId {
    let mut id = *pro_tx_hash;
    id.reverse();
    BlsShareId::from(id)
}

/// A quorum's whole secret key, which only tests and simulations have.
#[derive(Clone)]
pub struct QuorumKey(BlsSecretKey<BlsScIetf>);

impl QuorumKey {
    /// Derives a key from a seed.
    pub fn from_seed(seed: &[u8; 32]) -> Result<Self, ConsensusError> {
        BlsSecretKey::from_ikm(seed)
            .map(Self)
            .map_err(|_| ConsensusError::malformed("key", "no key can be derived"))
    }

    /// The key that verifies the quorum's signatures.
    pub fn public_key(&self) -> [u8; 48] {
        self.0.public_key().to_bytes()
    }

    /// Signs a sign hash as the quorum's members together would.
    pub fn sign(&self, sign_hash: &[u8; 32]) -> [u8; 96] {
        self.0.sign_digest(sign_hash).to_bytes()
    }
}
