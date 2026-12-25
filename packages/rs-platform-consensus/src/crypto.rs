use std::collections::HashSet;
use std::ops::Range;
use std::sync::{Arc, Mutex, PoisonError};

use bls12_381::Scalar;
use blst::min_pk::{PublicKey, Signature};
use blst::{MultiPoint, BLST_ERROR};
use dashcore_crypto::dash_pkc::bls::{BlsScIetf, BlsSecretKey, BlsShareId};
use sha2::{Digest, Sha256};

use crate::ConsensusError;

pub(crate) fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

/// The signatures validators and quorums make. Simulations replace [`Bls`] with something cheaper.
pub trait SignatureScheme: Send + Sync {
    /// Whether a signature over a sign hash is the key's.
    fn verify(&self, public_key: &[u8], sign_hash: &[u8; 32], signature: &[u8]) -> bool;

    /// Whether each of some signatures over one sign hash is that of the key before it.
    fn verify_each(&self, sign_hash: &[u8; 32], signatures: &[(&[u8], &[u8])]) -> Vec<bool> {
        signatures
            .iter()
            .map(|(public_key, signature)| self.verify(public_key, sign_hash, signature))
            .collect()
    }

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

    /// Halves what does not verify together until the bad ones are found. When there are some in
    /// both halves, one by one costs less.
    fn verify_each(&self, sign_hash: &[u8; 32], signatures: &[(&[u8], &[u8])]) -> Vec<bool> {
        match signatures {
            [] => Vec::new(),
            [(public_key, signature)] => {
                vec![verify_signature(public_key, sign_hash, signature)]
            }
            _ if verify_together(sign_hash, signatures) == Some(true) => {
                vec![true; signatures.len()]
            }
            _ => find_bad(sign_hash, signatures),
        }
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

/// Which of some signatures that do not verify together are good.
fn find_bad(sign_hash: &[u8; 32], signatures: &[(&[u8], &[u8])]) -> Vec<bool> {
    let mut are_good = vec![true; signatures.len()];
    let mut doubted = 0..signatures.len();
    while doubted.len() > FEW {
        let middle = doubted.start + doubted.len() / 2;
        let is_good = |half: Range<usize>| verify_together(sign_hash, &signatures[half]);
        doubted = match (
            is_good(doubted.start..middle) == Some(true),
            is_good(middle..doubted.end) == Some(true),
        ) {
            (true, false) => middle..doubted.end,
            (false, true) => doubted.start..middle,
            _ => break,
        };
    }
    for index in doubted {
        let (public_key, signature) = signatures[index];
        are_good[index] = verify_signature(public_key, sign_hash, signature);
    }
    are_good
}

/// So few signatures that halving them saves nothing.
const FEW: usize = 4;

/// How many signatures to remember, at least, and how many of the bad ones.
const REMEMBERED: usize = 1 << 14;

/// A scheme that remembers what it found out about signatures, so that none is verified twice.
/// Threads can verify ahead of the one that needs the answers.
pub struct Remembering {
    scheme: Arc<dyn SignatureScheme>,
    /// What is known by the signatures' digests: the newest ones, and those before them. Good and
    /// bad ones are apart, as anybody can make up any number of bad ones.
    good: Mutex<Known>,
    bad: Mutex<Known>,
}

type Known = [HashSet<[u8; 32]>; 2];

fn knows(known: &Mutex<Known>, digest: &[u8; 32]) -> bool {
    let known = known.lock().unwrap_or_else(PoisonError::into_inner);
    known.iter().any(|known| known.contains(digest))
}

fn remember(known: &Mutex<Known>, digests: impl IntoIterator<Item = [u8; 32]>) {
    let mut known = known.lock().unwrap_or_else(PoisonError::into_inner);
    known[0].extend(digests);
    if known[0].len() >= REMEMBERED {
        known.swap(0, 1);
        known[0].clear();
    }
}

impl Remembering {
    /// Remembers what another scheme finds.
    pub fn new(scheme: Arc<dyn SignatureScheme>) -> Self {
        Self {
            scheme,
            good: Mutex::default(),
            bad: Mutex::default(),
        }
    }

    /// Whether a signature is good, when that is known.
    fn recall(&self, digest: &[u8; 32]) -> Option<bool> {
        match knows(&self.good, digest) {
            true => Some(true),
            false => knows(&self.bad, digest).then_some(false),
        }
    }
}

fn signature_digest(public_key: &[u8], sign_hash: &[u8; 32], signature: &[u8]) -> [u8; 32] {
    Sha256::new()
        .chain_update((public_key.len() as u64).to_le_bytes())
        .chain_update(public_key)
        .chain_update(sign_hash)
        .chain_update(signature)
        .finalize()
        .into()
}

impl SignatureScheme for Remembering {
    fn verify(&self, public_key: &[u8], sign_hash: &[u8; 32], signature: &[u8]) -> bool {
        let digest = signature_digest(public_key, sign_hash, signature);
        if let Some(is_good) = self.recall(&digest) {
            return is_good;
        }
        let is_good = self.scheme.verify(public_key, sign_hash, signature);
        remember(if is_good { &self.good } else { &self.bad }, [digest]);
        is_good
    }

    fn verify_each(&self, sign_hash: &[u8; 32], signatures: &[(&[u8], &[u8])]) -> Vec<bool> {
        let digests: Vec<_> = signatures
            .iter()
            .map(|(key, signature)| signature_digest(key, sign_hash, signature))
            .collect();
        let mut known: Vec<_> = digests.iter().map(|digest| self.recall(digest)).collect();
        let unknown: Vec<_> = (0..signatures.len())
            .filter(|index| known[*index].is_none())
            .collect();
        let asked: Vec<_> = unknown.iter().map(|index| signatures[*index]).collect();
        let found = self.scheme.verify_each(sign_hash, &asked);
        for (index, is_good) in unknown.iter().zip(&found) {
            known[*index] = Some(*is_good);
        }
        for (store, wanted) in [(&self.good, true), (&self.bad, false)] {
            let found = unknown.iter().zip(&found);
            let found = found.filter(|(_, is_good)| **is_good == wanted);
            remember(store, found.map(|(index, _)| digests[*index]));
        }
        known.into_iter().map(|known| known == Some(true)).collect()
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
    match decode(public_key, signature) {
        Some((key, signature)) => is_signed(&key, sign_hash, &signature),
        None => false,
    }
}

/// Reads a key and a signature, unless one of them is no point of its group, or infinity.
fn decode(public_key: &[u8], signature: &[u8]) -> Option<(PublicKey, Signature)> {
    let public_key = <&[u8; 48]>::try_from(public_key).ok()?;
    let signature = <&[u8; 96]>::try_from(signature).ok()?;
    let key = PublicKey::key_validate(public_key).ok()?;
    Some((key, Signature::sig_validate(signature, true).ok()?))
}

fn is_signed(key: &PublicKey, sign_hash: &[u8; 32], signature: &Signature) -> bool {
    signature.verify(false, sign_hash, DOMAIN, &[], key, false) == BLST_ERROR::BLST_SUCCESS
}

/// The domain of the signatures quorums make, as Tenderdash and Dash Core use it.
const DOMAIN: &[u8] = b"BLS_SIG_BLS12381G2_XMD:SHA-256_SSWU_RO_NUL_";
const WEIGHT_BYTES: usize = 16;

/// Verifies signatures over one sign hash with a single pairing check: their sum, each times a
/// weight, against the same sum of their keys. The weights depend on all of the signatures, so
/// bad ones cannot be made to cancel each other out.
fn verify_together(sign_hash: &[u8; 32], signatures: &[(&[u8], &[u8])]) -> Option<bool> {
    let mut seed = Sha256::new().chain_update(sign_hash);
    let mut keys = Vec::with_capacity(signatures.len());
    let mut points = Vec::with_capacity(signatures.len());
    for (key, signature) in signatures {
        seed.update(key);
        seed.update(signature);
        let (key, point) = decode(key, signature)?;
        keys.push(key);
        points.push(point);
    }
    let seed = seed.finalize();
    let mut weights = Vec::with_capacity(signatures.len() * WEIGHT_BYTES);
    for index in 0..signatures.len() as u64 {
        let weight = Sha256::new()
            .chain_update(seed)
            .chain_update(index.to_le_bytes())
            .finalize();
        weights.extend(&weight[..WEIGHT_BYTES]);
    }
    let key = keys.mult(&weights, WEIGHT_BYTES * 8).to_public_key();
    let signature = points.mult(&weights, WEIGHT_BYTES * 8).to_signature();
    Some(is_signed(&key, sign_hash, &signature))
}

/// Recovers a quorum's signature from its members' shares, each with its member's proTxHash as
/// Dash Core prints it. A single share is the quorum's signature. Bad shares give a bad signature:
/// the caller has to verify it.
pub fn recover_threshold_signature(
    shares: &[([u8; 32], [u8; 96])],
) -> Result<[u8; 96], ConsensusError> {
    if let [(_, signature)] = shares {
        return Ok(*signature);
    }
    let failed = || ConsensusError::Signature("threshold share");
    let points = shares
        .iter()
        .map(|(_, signature)| Signature::from_bytes(signature).map_err(|_| failed()))
        .collect::<Result<Vec<_>, _>>()?;
    let weights = weights_at_zero(shares.iter().map(|(id, _)| id)).ok_or_else(failed)?;
    Ok(points.mult(&weights, SCALAR_BITS).to_signature().to_bytes())
}

/// Recovers a quorum's public key from all its members' shares, as
/// [`recover_threshold_signature`] recovers a signature.
fn recover_threshold_public_key(
    shares: &[([u8; 32], [u8; 48])],
) -> Result<[u8; 48], ConsensusError> {
    if let [(_, key)] = shares {
        return Ok(*key);
    }
    let failed = || ConsensusError::malformed("validator set", "an invalid public key share");
    let points = shares
        .iter()
        .map(|(_, key)| PublicKey::key_validate(key).map_err(|_| failed()))
        .collect::<Result<Vec<_>, _>>()?;
    let weights = weights_at_zero(shares.iter().map(|(id, _)| id)).ok_or_else(failed)?;
    let recovered = points
        .mult(&weights, SCALAR_BITS)
        .to_public_key()
        .to_bytes();
    PublicKey::key_validate(&recovered).map_err(|_| failed())?;
    Ok(recovered)
}

const SCALAR_BITS: usize = 255;

/// What to multiply the shares of members by, so that their sum is what the quorum's polynomial
/// is at zero: for each member, the product of `x / (x - own)` over the others. Nothing when there
/// are no members, or two with one ID.
fn weights_at_zero<'a>(pro_tx_hashes: impl Iterator<Item = &'a [u8; 32]>) -> Option<Vec<u8>> {
    let ids: Vec<_> = pro_tx_hashes
        .map(|pro_tx_hash| {
            // The hash as Dash Core prints it is a number whose lowest byte comes first.
            let mut wide = [0; 64];
            wide[..32].copy_from_slice(pro_tx_hash);
            Scalar::from_bytes_wide(&wide)
        })
        .collect();
    let divisors = ids.iter().enumerate().map(|(index, own)| {
        let others = ids.iter().enumerate().filter(|(other, _)| *other != index);
        others.fold(*own, |product, (_, id)| product * (id - own))
    });
    let mut before = Scalar::one();
    let divisors: Vec<_> = divisors
        .map(|divisor| {
            let product = before;
            before *= divisor;
            (divisor, product)
        })
        .collect();
    if divisors.is_empty() {
        return None;
    }
    let product: Scalar = ids.iter().product();
    // One inversion serves them all.
    let mut inverse = Option::<Scalar>::from(before.invert())? * product;
    let mut weights = vec![0; ids.len() * 32];
    for (weight, (divisor, before)) in weights.chunks_mut(32).zip(&divisors).rev() {
        weight.copy_from_slice(&(inverse * before).to_bytes());
        inverse *= divisor;
    }
    Some(weights)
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

#[cfg(test)]
mod tests {
    use dashcore_crypto::dash_pkc::bls::{BlsPublicKey, BlsSigShare, BlsSignature};

    use super::*;

    const HASH: [u8; 32] = [9; 32];

    /// The keys of a quorum's members, and their signatures over the hash.
    fn quorum(size: u8) -> Vec<([u8; 48], [u8; 96])> {
        let members: Vec<_> = (0..size).map(|index| sha256(&[index])).collect();
        let (_, shares) = QuorumKey::split(&[7; 32], usize::from(size), &members).unwrap();
        let signed = shares.iter().map(|key| (key.public_key(), key.sign(&HASH)));
        signed.collect()
    }

    fn slices(signatures: &[([u8; 48], [u8; 96])]) -> Vec<(&[u8], &[u8])> {
        let slices = signatures
            .iter()
            .map(|(key, signature)| (&key[..], &signature[..]));
        slices.collect()
    }

    /// Verifies as the library that Dash's other Rust code uses.
    fn verifies_elsewhere(key: &[u8], signature: &[u8]) -> bool {
        let (Ok(key), Ok(signature)) = (key.try_into(), signature.try_into()) else {
            return false;
        };
        let key = BlsPublicKey::<BlsScIetf>::from_bytes(key);
        let signature = BlsSignature::<BlsScIetf>::from_bytes(signature);
        key.is_ok_and(|key| signature.is_ok_and(|one| key.verify_digest(&HASH, &one).is_ok()))
    }

    fn sum(signatures: [&[u8; 96]; 2]) -> [u8; 96] {
        let signatures =
            signatures.map(|bytes| BlsSignature::<BlsScIetf>::from_bytes(bytes).unwrap());
        BlsSignature::aggregate(&[&signatures[0], &signatures[1]])
            .unwrap()
            .to_bytes()
    }

    #[test]
    fn should_verify_signatures_together_as_it_does_one_by_one() {
        let good = quorum(12);
        for count in 0..=good.len() {
            assert_eq!(
                Bls.verify_each(&HASH, &slices(&good[..count])),
                vec![true; count]
            );
        }
        for (key, signature) in slices(&good) {
            assert!(Bls.verify(key, &HASH, signature) && verifies_elsewhere(key, signature));
        }
        assert_eq!(Bls.verify_each(&[8; 32], &slices(&good)), vec![false; 12]);

        let infinity = |length| {
            let mut point = vec![0; length];
            point[0] = 0xc0;
            point
        };
        let (no_key, no_signature) = (infinity(48), infinity(96));
        for (key, signature) in [
            (&good[0].0[..], &good[1].1[..]),
            (&good[0].0[..], &no_signature[..]),
            (&no_key[..], &good[0].1[..]),
            (&no_key[..], &no_signature[..]),
            (&good[0].0[..47], &good[0].1[..]),
            (&good[0].0[..], &[][..]),
            (&[0xff; 48][..], &good[0].1[..]),
        ] {
            assert!(!Bls.verify(key, &HASH, signature));
            assert!(!verifies_elsewhere(key, signature));
            for place in [0, 5, 11] {
                let mut signatures = slices(&good);
                signatures[place] = (key, signature);
                let expected: Vec<_> = (0..12).map(|index| index != place).collect();
                assert_eq!(Bls.verify_each(&HASH, &signatures), expected);
            }
        }
    }

    #[test]
    fn should_not_let_bad_signatures_cancel_each_other_out() {
        let good = quorum(4);
        let shift = &good[3].1;
        let negated = BlsSignature::<BlsScIetf>::from_bytes(&good[1].1)
            .and_then(|signature| signature.sub_insecure(&BlsSignature::from_bytes(shift)?))
            .unwrap()
            .to_bytes();
        let bad = [
            (good[0].0, sum([&good[0].1, shift])),
            (good[1].0, negated),
            good[2],
        ];
        let sum_of = |signatures: &[([u8; 48], [u8; 96])]| {
            sum([&sum([&signatures[0].1, &signatures[1].1]), &signatures[2].1])
        };
        assert_eq!(sum_of(&bad), sum_of(&good));

        assert_eq!(verify_together(&HASH, &slices(&bad)), Some(false));
        let remembering = Remembering::new(Arc::new(Bls));
        for scheme in [&Bls as &dyn SignatureScheme, &remembering, &remembering] {
            let found = scheme.verify_each(&HASH, &slices(&bad));
            assert_eq!(found, [false, false, true]);
        }
        let known = |(key, signature): (&[u8], &[u8])| {
            remembering.recall(&signature_digest(key, &HASH, signature))
        };
        let known: Vec<_> = slices(&bad).into_iter().map(known).collect();
        assert_eq!(known, [Some(false), Some(false), Some(true)]);
    }

    #[test]
    fn should_remember_what_it_verified_together() {
        let good = quorum(5);
        let remembering = Remembering::new(Arc::new(Bls));
        assert_eq!(remembering.verify_each(&HASH, &slices(&good)), [true; 5]);
        for (key, signature) in &good {
            let known = |hash| remembering.recall(&signature_digest(key, hash, signature));
            assert_eq!((known(&HASH), known(&[8; 32])), (Some(true), None));
        }
    }

    #[test]
    fn should_recover_what_the_whole_key_makes() {
        for (size, threshold) in [(2, 2), (4, 3), (12, 9), (100, 67)] {
            let members: Vec<_> = (0..size).map(|index| sha256(&[index])).collect();
            let (whole, keys) = QuorumKey::split(&[7; 32], threshold, &members).unwrap();
            let signature = |(id, key): (&[u8; 32], &QuorumKey)| (*id, key.sign(&HASH));
            let mut signatures: Vec<_> = members.iter().zip(&keys).map(signature).collect();
            let key = |(id, key): (&[u8; 32], &QuorumKey)| (*id, key.public_key());
            let keys: Vec<_> = members.iter().zip(&keys).map(key).collect();
            assert_eq!(
                recover_threshold_public_key(&keys).unwrap(),
                whole.public_key()
            );
            for _ in 0..3 {
                signatures.rotate_left(1);
                let recovered = recover_threshold_signature(&signatures[..threshold]).unwrap();
                assert_eq!(recovered, whole.sign(&HASH));
            }
            let others = signatures[..threshold].iter().map(|share| {
                BlsSigShare::<BlsScIetf>::new(
                    share_id(&share.0),
                    BlsSignature::from_bytes(&share.1).unwrap(),
                )
            });
            let others: Vec<_> = others.collect();
            let others = BlsSignature::recover_shares(&others.iter().collect::<Vec<_>>()).unwrap();
            assert_eq!(others.to_bytes(), whole.sign(&HASH));
            let too_few = recover_threshold_signature(&signatures[..threshold - 1]);
            assert_ne!(too_few.unwrap(), whole.sign(&HASH));
        }
    }

    #[test]
    fn should_recover_nothing_from_shares_that_cannot_be_right() {
        let members = [[1; 32], [2; 32], [3; 32]];
        let (_, keys) = QuorumKey::split(&[7; 32], 2, &members).unwrap();
        let share = |index: usize| (members[index], keys[index].sign(&HASH));
        // The group's order, which is zero as a scalar.
        let mut order = (-Scalar::one()).to_bytes();
        order[0] += 1;
        let no_point = (members[1], [0xff; 96]);
        for shares in [
            vec![],
            vec![share(0), share(0)],
            vec![share(0), ([0; 32], share(1).1)],
            vec![share(0), (order, share(1).1)],
            vec![share(0), no_point],
        ] {
            assert!(recover_threshold_signature(&shares).is_err());
        }
        let bad_key = [([1; 32], keys[0].public_key()), ([2; 32], [0xff; 48])];
        assert!(recover_threshold_public_key(&bad_key).is_err());
    }
}
