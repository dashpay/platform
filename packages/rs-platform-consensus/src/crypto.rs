use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};

use dashcore_crypto::dash_pkc::bls::{
    BlsPkShare, BlsPublicKey, BlsScIetf, BlsSecretKey, BlsShareId, BlsSigShare, BlsSignature,
};
use sha2::{Digest, Sha256};

use crate::ConsensusError;

pub(crate) fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

/// The signatures validators and quorums make. Simulations replace [`Bls`] with something cheaper.
pub trait SignatureScheme: Send + Sync {
    /// Whether a signature over a sign hash is the key's.
    fn verify(&self, public_key: &[u8], sign_hash: &[u8; 32], signature: &[u8]) -> bool;

    /// Recovers a quorum's signature from its members' shares.
    fn recover_signature(
        &self,
        shares: &[([u8; 32], [u8; 96])],
    ) -> Result<[u8; 96], ConsensusError>;

    /// Recovers a quorum's public key from all its members' shares.
    fn recover_public_key(
        &self,
        shares: &[([u8; 32], [u8; 48])],
    ) -> Result<[u8; 48], ConsensusError>;
}

/// The BLS signatures of Dash's quorums.
#[derive(Debug, Clone, Copy, Default)]
pub struct Bls;

impl SignatureScheme for Bls {
    fn verify(&self, public_key: &[u8], sign_hash: &[u8; 32], signature: &[u8]) -> bool {
        verify_signature(public_key, sign_hash, signature)
    }

    fn recover_signature(
        &self,
        shares: &[([u8; 32], [u8; 96])],
    ) -> Result<[u8; 96], ConsensusError> {
        recover_threshold_signature(shares)
    }

    fn recover_public_key(
        &self,
        shares: &[([u8; 32], [u8; 48])],
    ) -> Result<[u8; 48], ConsensusError> {
        recover_threshold_public_key(shares)
    }
}

/// How many good signatures to remember, at least.
const REMEMBERED: usize = 1 << 14;

/// A scheme that remembers the signatures it found good, so that none is verified twice. Threads
/// can verify ahead of the one that needs the answers.
pub struct Remembering {
    scheme: Arc<dyn SignatureScheme>,
    /// The digests of good signatures: the newest ones, and those before them.
    good: Mutex<[HashSet<[u8; 32]>; 2]>,
}

impl Remembering {
    /// Remembers what another scheme finds.
    pub fn new(scheme: Arc<dyn SignatureScheme>) -> Self {
        Self {
            scheme,
            good: Mutex::default(),
        }
    }
}

impl SignatureScheme for Remembering {
    fn verify(&self, public_key: &[u8], sign_hash: &[u8; 32], signature: &[u8]) -> bool {
        let digest = Sha256::new()
            .chain_update((public_key.len() as u64).to_le_bytes())
            .chain_update(public_key)
            .chain_update(sign_hash)
            .chain_update(signature)
            .finalize()
            .into();
        {
            let good = self.good.lock().unwrap_or_else(PoisonError::into_inner);
            if good.iter().any(|good| good.contains(&digest)) {
                return true;
            }
        }
        let is_good = self.scheme.verify(public_key, sign_hash, signature);
        if is_good {
            let mut good = self.good.lock().unwrap_or_else(PoisonError::into_inner);
            good[0].insert(digest);
            if good[0].len() >= REMEMBERED {
                good.swap(0, 1);
                good[0].clear();
            }
        }
        is_good
    }

    fn recover_signature(
        &self,
        shares: &[([u8; 32], [u8; 96])],
    ) -> Result<[u8; 96], ConsensusError> {
        self.scheme.recover_signature(shares)
    }

    fn recover_public_key(
        &self,
        shares: &[([u8; 32], [u8; 48])],
    ) -> Result<[u8; 48], ConsensusError> {
        self.scheme.recover_public_key(shares)
    }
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
fn recover_threshold_public_key(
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

/// A secret key: a quorum's whole one, which only tests and simulations have, or a member's share.
#[derive(Clone)]
pub struct QuorumKey(BlsSecretKey<BlsScIetf>);

impl QuorumKey {
    /// Derives a key from a seed.
    pub fn from_seed(seed: &[u8; 32]) -> Result<Self, ConsensusError> {
        BlsSecretKey::from_ikm(seed)
            .map(Self)
            .map_err(|_| ConsensusError::malformed("key", "no key can be derived"))
    }

    /// Reads a member's share.
    pub fn from_secret(secret: &[u8; 32]) -> Result<Self, ConsensusError> {
        BlsSecretKey::from_bytes(secret)
            .map(Self)
            .map_err(|_| ConsensusError::malformed("key", "it is no secret key"))
    }

    /// Derives a quorum's key from a seed, and the shares of its members. Any `threshold` of the
    /// shares make the quorum's signatures.
    pub fn split(
        seed: &[u8; 32],
        threshold: usize,
        members: &[[u8; 32]],
    ) -> Result<(Self, Vec<Self>), ConsensusError> {
        let coefficients = (0..threshold.max(1) as u64)
            .map(|index| {
                let mut input = seed.to_vec();
                input.extend(index.to_le_bytes());
                Self::from_seed(&sha256(&input))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let keys: Vec<_> = coefficients.iter().map(|key| &key.0).collect();
        if let [key] = keys[..] {
            return Ok((Self(key.clone()), vec![Self(key.clone()); members.len()]));
        }
        let shares = members
            .iter()
            .map(|member| {
                BlsSecretKey::derive_share(&keys, &share_id(member))
                    .map(Self)
                    .map_err(|_| ConsensusError::malformed("key", "no share can be derived"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok((Self(keys[0].clone()), shares))
    }

    /// The secret itself, for test networks.
    pub fn secret(&self) -> [u8; 32] {
        *self.0.to_bytes()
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
