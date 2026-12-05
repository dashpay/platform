//! The key set of a `P2pqsh` platform address, and the signatures that spend from one.
//!
//! A `P2pqsh` address is the tagged hash, as BIP-340 defines one and as a `P2pqkh` address is,
//! of a threshold, the number of keys, and for each key its key type and the hash of its public
//! key, under the tag [`P2PQSH_HASH_DOMAIN_TAG`]. The hash of a key is a tagged hash too, under
//! [`P2PQSH_KEY_HASH_DOMAIN_TAG`]. A spend is authorized by the signatures of exactly
//! `threshold` keys of the set. It is what replaces `P2sh`, which on Platform only ever means a
//! multisig: there is no script.
//!
//! The address commits to the hash of each key and not to the key, so a spend reveals only the
//! keys that sign it: two of three ML-DSA-65 keys are 3,904 bytes of key and one hash, where
//! three keys would be 5,856.
//!
//! A set may hold one classical key type, `ECDSA_SECP256K1`, beside the post-quantum ones, so
//! that a key pair of each kind can be required together. Classical keys must number fewer
//! than the threshold: whatever keys sign, at least one of them is post-quantum, and the
//! classical keys of a set can never spend alone.
//!
//! A key of a set signs the signable bytes of its transition under [`P2PQSH_SIGNING_CONTEXT`]:
//! a post-quantum key as the context string of its scheme, and an ECDSA key by signing the
//! context string followed by the signable bytes. A signature made for a set is therefore not
//! a witness of the `P2pqkh` or the `P2pkh` address of the same key, and neither of those is a
//! signature for a set. Without that, a co-signer who builds a transition that also spends from
//! a signer's own address could use the signature it was handed for the set to spend from that
//! address too.

use crate::address_funds::PlatformAddress;
use crate::identity::KeyType;
use crate::util::{ecdsa, ml_dsa_65, slh_dsa_sha2_128s};
use crate::ProtocolError;
use dashcore::crypto::ecdsa::EcdsaSecretKey;
use dashcore::hashes::{sha256, sha256t, HashEngine};
use dashcore::signer;
use platform_version::version::PlatformVersion;

/// The size of the hash of a `P2pqsh` address, and of the hash of each key of its set.
pub const P2PQSH_HASH_SIZE: usize = 32;

/// The tag of the tagged hash a `P2pqsh` address is.
pub const P2PQSH_HASH_DOMAIN_TAG: &[u8] = b"DASH_PLATFORM_P2PQSH";

/// The tag of the tagged hash of a key of a set.
pub const P2PQSH_KEY_HASH_DOMAIN_TAG: &[u8] = b"DASH_PLATFORM_P2PQSH_KEY";

/// The tagged hash engine of a `P2pqsh` address: SHA-256 started on the hash of
/// [`P2PQSH_HASH_DOMAIN_TAG`], twice, a block computed when this is compiled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct P2pqshHashTag;

impl sha256t::Tag for P2pqshHashTag {
    const MIDSTATE: sha256::Midstate = sha256::Midstate::hash_tag(P2PQSH_HASH_DOMAIN_TAG);
}

/// The tagged hash engine of a key of a set: SHA-256 started on the hash of
/// [`P2PQSH_KEY_HASH_DOMAIN_TAG`], twice, a block computed when this is compiled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct P2pqshKeyHashTag;

impl sha256t::Tag for P2pqshKeyHashTag {
    const MIDSTATE: sha256::Midstate = sha256::Midstate::hash_tag(P2PQSH_KEY_HASH_DOMAIN_TAG);
}

/// The context a key of a set signs under.
pub const P2PQSH_SIGNING_CONTEXT: &[u8] = b"DASH_PLATFORM_ADDRESS_SET";

/// The size of a compressed secp256k1 public key, the form an ECDSA key of a set is given in.
const ECDSA_PUBLIC_KEY_SIZE: usize = 33;

/// How a key type may be used in a set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyKind {
    /// A signature scheme that stays secure against a quantum computer.
    PostQuantum,
    /// A signature scheme that does not, admitted so a set can require one beside a
    /// post-quantum key.
    Classical,
}

/// How a `P2pqsh` set may use a key of `key_type` and the size of an encoded public key of
/// the type, or `None` when a set may not hold one. A key encapsulation key signs nothing, a
/// hash of a key is not a key, and the other classical key types are not signature schemes
/// Platform verifies from a public key alone.
///
/// The one place that says which key types a set may hold. The match is exhaustive on
/// purpose: a key type added later does not compile until it says whether a set may hold it.
const fn key_kind_and_size(key_type: KeyType) -> Option<(KeyKind, usize)> {
    match key_type {
        KeyType::ML_DSA_65 => Some((KeyKind::PostQuantum, ml_dsa_65::PUBLIC_KEY_SIZE)),
        KeyType::SLH_DSA_SHA2_128S => {
            Some((KeyKind::PostQuantum, slh_dsa_sha2_128s::PUBLIC_KEY_SIZE))
        }
        KeyType::ECDSA_SECP256K1 => Some((KeyKind::Classical, ECDSA_PUBLIC_KEY_SIZE)),
        KeyType::BLS12_381
        | KeyType::ECDSA_HASH160
        | KeyType::BIP13_SCRIPT_HASH
        | KeyType::EDDSA_25519_HASH160
        | KeyType::ML_KEM_768
        | KeyType::ML_KEM_1024
        | KeyType::ML_DSA_65_HASH256 => None,
    }
}

fn key_type_not_allowed(key_type: KeyType) -> ProtocolError {
    ProtocolError::AddressWitnessError(format!(
        "a P2PQSH key set does not take a key of type {key_type}: it takes ML_DSA_65, SLH_DSA_SHA2_128S and ECDSA_SECP256K1 keys"
    ))
}

/// One key of a set as its address commits to it: the key type and the hash of the public
/// key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AddressKeySetKey {
    /// The type of the key.
    pub key_type: KeyType,
    /// The hash of the public key ([`AddressKeySet::key_hash`]).
    pub key_hash: [u8; P2PQSH_HASH_SIZE],
}

/// The key set of a `P2pqsh` platform address: a threshold and the keys, in the order the
/// address commits to them. Holding one means the set is one an address can be spent from:
/// its size, its threshold and its key types are within the rules.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AddressKeySet {
    threshold: u8,
    keys: Vec<AddressKeySetKey>,
}

impl AddressKeySet {
    /// Whether a set may hold a key of `key_type`: `ML_DSA_65`, `SLH_DSA_SHA2_128S` and
    /// `ECDSA_SECP256K1`.
    pub const fn is_allowed_key_type(key_type: KeyType) -> bool {
        key_kind_and_size(key_type).is_some()
    }

    /// Whether `key_type` is a post-quantum signature scheme a set may hold. At least one key
    /// of these types signs every spend from a set.
    pub const fn is_post_quantum_key_type(key_type: KeyType) -> bool {
        matches!(key_kind_and_size(key_type), Some((KeyKind::PostQuantum, _)))
    }

    /// The set of `threshold` and `keys`.
    ///
    /// # Errors
    /// `AddressWitnessError` when the set is not one an address can be spent from:
    /// - it holds no key, or more than `max_p2pqsh_keys`;
    /// - the threshold is zero or more than the number of keys;
    /// - a key is of a type a set may not hold;
    /// - its classical keys number as many as the threshold or more, so they could spend
    ///   without a post-quantum key.
    ///
    /// `AddressWitnessError` too when `platform_version` has no `max_p2pqsh_keys`: the address
    /// type does not exist at that version.
    pub fn new(
        threshold: u8,
        keys: Vec<AddressKeySetKey>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        Self::check_key_count(keys.len(), platform_version)?;
        if threshold == 0 || usize::from(threshold) > keys.len() {
            return Err(ProtocolError::AddressWitnessError(format!(
                "a P2PQSH key set of {} keys has a threshold of {threshold}, it is from 1 to the number of keys",
                keys.len()
            )));
        }
        let mut classical_keys = 0usize;
        for key in &keys {
            match key_kind_and_size(key.key_type) {
                Some((KeyKind::PostQuantum, _)) => {}
                Some((KeyKind::Classical, _)) => classical_keys += 1,
                None => return Err(key_type_not_allowed(key.key_type)),
            }
        }
        if classical_keys >= usize::from(threshold) {
            return Err(ProtocolError::AddressWitnessError(format!(
                "a P2PQSH key set with a threshold of {threshold} holds {classical_keys} classical keys: they must number fewer than the threshold, so that a post-quantum key signs every spend"
            )));
        }
        Ok(Self { threshold, keys })
    }

    /// Holds a set of `key_count` keys to the size a set may have, from one key to
    /// `max_p2pqsh_keys`. [`Self::new`] checks it; a caller that has to hash the keys of a
    /// set before it can build one checks it first, so that a set that is too large costs
    /// nothing.
    ///
    /// # Errors
    /// `AddressWitnessError` when the count is out of range, or when `platform_version` has
    /// no `max_p2pqsh_keys`.
    pub fn check_key_count(
        key_count: usize,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        let Some(max_keys) = platform_version.system_limits.max_p2pqsh_keys else {
            return Err(ProtocolError::AddressWitnessError(
                "P2PQSH addresses are not active at this protocol version".to_string(),
            ));
        };
        if key_count == 0 || key_count > usize::from(max_keys) {
            return Err(ProtocolError::AddressWitnessError(format!(
                "a P2PQSH key set holds {key_count} keys, it holds from 1 to {max_keys}"
            )));
        }
        Ok(())
    }

    /// The number of keys that sign a spend.
    pub fn threshold(&self) -> u8 {
        self.threshold
    }

    /// The keys, in the order the address commits to them.
    pub fn keys(&self) -> &[AddressKeySetKey] {
        &self.keys
    }

    /// The hash a set commits to for `public_key` of `key_type`: the tagged hash, under
    /// [`P2PQSH_KEY_HASH_DOMAIN_TAG`], of the number of the key type as one byte followed by
    /// the encoded public key (a compressed key of 33 bytes for `ECDSA_SECP256K1`).
    ///
    /// # Errors
    /// `AddressWitnessError` when a set may not hold the key type, or when `public_key` does
    /// not have the size of an encoded public key of the type.
    pub fn key_hash(
        key_type: KeyType,
        public_key: &[u8],
    ) -> Result<[u8; P2PQSH_HASH_SIZE], ProtocolError> {
        let (_, public_key_size) =
            key_kind_and_size(key_type).ok_or_else(|| key_type_not_allowed(key_type))?;
        if public_key.len() != public_key_size {
            return Err(ProtocolError::AddressWitnessError(format!(
                "the public key is {} bytes, a {key_type} public key is {public_key_size} bytes",
                public_key.len()
            )));
        }
        let mut engine = sha256t::Hash::<P2pqshKeyHashTag>::engine();
        engine.input(&[key_type as u8]);
        engine.input(public_key);
        Ok(sha256t::Hash::from_engine(engine).to_byte_array())
    }

    /// The number of bytes a node hashes for the key hash of a public key of
    /// `public_key_size` bytes: the key type and the key. The block the tag fills is a
    /// constant and is not hashed again.
    pub const fn key_hashed_size(public_key_size: usize) -> usize {
        1 + public_key_size
    }

    /// The number of bytes a node hashes into the address: the threshold, the number of keys,
    /// and the key type and key hash of each key. The block the tag fills is a constant and is
    /// not hashed again.
    pub fn hashed_size(&self) -> usize {
        2 + self.keys.len() * (1 + P2PQSH_HASH_SIZE)
    }

    /// The hash of the address of this set: the tagged hash, under
    /// [`P2PQSH_HASH_DOMAIN_TAG`], of the threshold as one byte, the number of keys as one
    /// byte, and for each key the number of its key type as one byte followed by its key hash.
    pub fn hash(&self) -> [u8; P2PQSH_HASH_SIZE] {
        let mut engine = sha256t::Hash::<P2pqshHashTag>::engine();
        // `new` holds the number of keys to `max_p2pqsh_keys`, a byte.
        engine.input(&[self.threshold, self.keys.len() as u8]);
        for key in &self.keys {
            engine.input(&[key.key_type as u8]);
            engine.input(&key.key_hash);
        }
        sha256t::Hash::from_engine(engine).to_byte_array()
    }

    /// The `P2pqsh` address of this set.
    pub fn address(&self) -> PlatformAddress {
        PlatformAddress::P2pqsh(self.hash())
    }

    /// The encoded public key of the key pair the 32 byte `private_key` generates for
    /// `key_type`, in the form a set hashes it: a compressed key for `ECDSA_SECP256K1`.
    ///
    /// # Errors
    /// `AddressWitnessError` when a set may not hold the key type or the private key is not a
    /// key of the type, and `PrivateKeySizeError` when it is not 32 bytes.
    pub fn public_key_from_private_key(
        key_type: KeyType,
        private_key: &[u8],
    ) -> Result<Vec<u8>, ProtocolError> {
        match key_type {
            KeyType::ML_DSA_65 => Ok(ml_dsa_65::public_key_from_seed(
                ml_dsa_65::seed_from_private_key(private_key)?,
            )),
            KeyType::SLH_DSA_SHA2_128S => Ok(slh_dsa_sha2_128s::public_key_from_seed(
                slh_dsa_sha2_128s::seed_from_private_key(private_key)?,
            )),
            KeyType::ECDSA_SECP256K1 => {
                let private_key: &[u8; 32] =
                    private_key
                        .try_into()
                        .map_err(|_| ProtocolError::PrivateKeySizeError {
                            got: private_key.len() as u32,
                        })?;
                EcdsaSecretKey::from_bytes(private_key)
                    .map(|secret_key| secret_key.public_key().to_compressed().to_vec())
                    .map_err(|e| ProtocolError::AddressWitnessError(e.to_string()))
            }
            KeyType::BLS12_381
            | KeyType::ECDSA_HASH160
            | KeyType::BIP13_SCRIPT_HASH
            | KeyType::EDDSA_25519_HASH160
            | KeyType::ML_KEM_768
            | KeyType::ML_KEM_1024
            | KeyType::ML_DSA_65_HASH256 => Err(key_type_not_allowed(key_type)),
        }
    }

    /// What an ECDSA key of a set signs: the signing context followed by `data`.
    fn ecdsa_signed_bytes(data: &[u8]) -> Vec<u8> {
        let mut signed = Vec::with_capacity(P2PQSH_SIGNING_CONTEXT.len() + data.len());
        signed.extend_from_slice(P2PQSH_SIGNING_CONTEXT);
        signed.extend_from_slice(data);
        signed
    }

    /// The number of bytes an ECDSA key of a set hashes for a signature over `data_len` bytes
    /// of signable bytes: the signing context and the bytes.
    pub const fn ecdsa_signed_size(data_len: usize) -> usize {
        P2PQSH_SIGNING_CONTEXT.len() + data_len
    }

    /// Signs `data` as a key of a set, with the key pair the 32 byte `private_key` generates
    /// for `key_type`. A post-quantum key signs deterministically.
    ///
    /// # Errors
    /// `AddressWitnessError` when a set may not hold the key type or signing fails, and
    /// `PrivateKeySizeError` when the private key is not 32 bytes.
    pub fn sign(
        key_type: KeyType,
        private_key: &[u8],
        data: &[u8],
    ) -> Result<Vec<u8>, ProtocolError> {
        match key_type {
            KeyType::ML_DSA_65 => ml_dsa_65::sign_with_context(
                data,
                ml_dsa_65::seed_from_private_key(private_key)?,
                P2PQSH_SIGNING_CONTEXT,
            )
            .map_err(|e| ProtocolError::AddressWitnessError(e.to_string())),
            KeyType::SLH_DSA_SHA2_128S => slh_dsa_sha2_128s::sign_with_context(
                data,
                slh_dsa_sha2_128s::seed_from_private_key(private_key)?,
                P2PQSH_SIGNING_CONTEXT,
            )
            .map_err(|e| ProtocolError::AddressWitnessError(e.to_string())),
            KeyType::ECDSA_SECP256K1 => signer::sign(&Self::ecdsa_signed_bytes(data), private_key)
                .map(|signature| signature.to_vec())
                .map_err(|e| ProtocolError::AddressWitnessError(e.to_string())),
            KeyType::BLS12_381
            | KeyType::ECDSA_HASH160
            | KeyType::BIP13_SCRIPT_HASH
            | KeyType::EDDSA_25519_HASH160
            | KeyType::ML_KEM_768
            | KeyType::ML_KEM_1024
            | KeyType::ML_DSA_65_HASH256 => Err(key_type_not_allowed(key_type)),
        }
    }

    /// Verifies that `signature` is the signature of a key of a set over `data`, made by the
    /// owner of `public_key` of `key_type`.
    ///
    /// # Errors
    /// `AddressWitnessError` when a set may not hold the key type, the key or the signature
    /// is not well formed, or the signature does not verify under the signing context.
    pub fn verify_signature(
        key_type: KeyType,
        public_key: &[u8],
        data: &[u8],
        signature: &[u8],
    ) -> Result<(), ProtocolError> {
        match key_type {
            KeyType::ML_DSA_65 => ml_dsa_65::verify_data_signature_with_context(
                data,
                signature,
                public_key,
                P2PQSH_SIGNING_CONTEXT,
            )
            .map_err(|e| ProtocolError::AddressWitnessError(e.to_string())),
            KeyType::SLH_DSA_SHA2_128S => slh_dsa_sha2_128s::verify_data_signature_with_context(
                data,
                signature,
                public_key,
                P2PQSH_SIGNING_CONTEXT,
            )
            .map_err(|e| ProtocolError::AddressWitnessError(e.to_string())),
            KeyType::ECDSA_SECP256K1 => {
                ecdsa::verify_data_signature(&Self::ecdsa_signed_bytes(data), signature, public_key)
                    .map_err(|e| ProtocolError::AddressWitnessError(e.to_string()))
            }
            KeyType::BLS12_381
            | KeyType::ECDSA_HASH160
            | KeyType::BIP13_SCRIPT_HASH
            | KeyType::EDDSA_25519_HASH160
            | KeyType::ML_KEM_768
            | KeyType::ML_KEM_1024
            | KeyType::ML_DSA_65_HASH256 => Err(key_type_not_allowed(key_type)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address_funds::{AddressPublicKey, P2pqkhWitnessForm};
    use crate::util::hash::hash_single;

    const SEED: [u8; 32] = [7; 32];

    fn key(key_type: KeyType, seed: u8) -> AddressKeySetKey {
        let public_key = AddressKeySet::public_key_from_private_key(key_type, &[seed; 32])
            .expect("expected a public key");
        AddressKeySetKey {
            key_type,
            key_hash: AddressKeySet::key_hash(key_type, &public_key).expect("expected a key hash"),
        }
    }

    /// A key with a made-up hash, where the test does not sign with it.
    fn hashed(key_type: KeyType, byte: u8) -> AddressKeySetKey {
        AddressKeySetKey {
            key_type,
            key_hash: [byte; 32],
        }
    }

    fn set(threshold: u8, keys: Vec<AddressKeySetKey>) -> Result<AddressKeySet, ProtocolError> {
        AddressKeySet::new(threshold, keys, PlatformVersion::latest())
    }

    #[test]
    fn should_allow_the_post_quantum_schemes_and_one_classical_scheme() {
        use strum::IntoEnumIterator;
        let allowed: Vec<KeyType> = KeyType::iter()
            .filter(|key_type| AddressKeySet::is_allowed_key_type(*key_type))
            .collect();
        assert_eq!(
            allowed,
            [
                KeyType::ECDSA_SECP256K1,
                KeyType::ML_DSA_65,
                KeyType::SLH_DSA_SHA2_128S
            ]
        );
        let post_quantum: Vec<KeyType> = KeyType::iter()
            .filter(|key_type| AddressKeySet::is_post_quantum_key_type(*key_type))
            .collect();
        assert_eq!(
            post_quantum,
            [KeyType::ML_DSA_65, KeyType::SLH_DSA_SHA2_128S]
        );
        for key_type in KeyType::iter().filter(|key_type| !allowed.contains(key_type)) {
            assert!(AddressKeySet::key_hash(key_type, &[1; 33]).is_err());
            assert!(AddressKeySet::sign(key_type, &SEED, b"message").is_err());
            assert!(AddressKeySet::public_key_from_private_key(key_type, &SEED).is_err());
            assert!(
                AddressKeySet::verify_signature(key_type, &[1; 33], b"message", &[1; 65]).is_err()
            );
            assert!(set(1, vec![hashed(key_type, 1)]).is_err(), "{key_type}");
        }
    }

    /// The bytes of a BIP-340 tagged hash of `message` under `tag`, written out:
    /// `SHA-256(SHA-256(tag) || SHA-256(tag) || message)`.
    fn tagged_hash(tag: &[u8], message: &[u8]) -> [u8; 32] {
        let tag_hash = hash_single(tag);
        let mut preimage = tag_hash.to_vec();
        preimage.extend_from_slice(&tag_hash);
        preimage.extend_from_slice(message);
        hash_single(&preimage)
    }

    #[test]
    fn should_hash_a_key_with_its_tag_and_its_type() {
        let public_key = ml_dsa_65::public_key_from_seed(&SEED);
        let mut message = vec![5];
        message.extend_from_slice(&public_key);
        assert_eq!(
            AddressKeySet::key_hash(KeyType::ML_DSA_65, &public_key).unwrap(),
            tagged_hash(b"DASH_PLATFORM_P2PQSH_KEY", &message)
        );
        assert_eq!(
            AddressKeySet::key_hashed_size(public_key.len()),
            message.len()
        );
        // Not the hash of the P2PQKH address of the same key, nor the data of an
        // ML_DSA_65_HASH256 identity key of it.
        assert_ne!(
            AddressKeySet::key_hash(KeyType::ML_DSA_65, &public_key).unwrap(),
            AddressPublicKey::from_private_key(KeyType::ML_DSA_65, &SEED)
                .unwrap()
                .hash()
        );
        assert_ne!(
            AddressKeySet::key_hash(KeyType::ML_DSA_65, &public_key).unwrap(),
            ml_dsa_65::public_key_hash_from_seed(&SEED)
        );
        // A key of the wrong size has no hash.
        for (key_type, size) in [
            (KeyType::ML_DSA_65, 1952),
            (KeyType::SLH_DSA_SHA2_128S, 32),
            (KeyType::ECDSA_SECP256K1, 33),
        ] {
            assert!(AddressKeySet::key_hash(key_type, &vec![2; size]).is_ok());
            assert!(AddressKeySet::key_hash(key_type, &vec![2; size - 1]).is_err());
            assert!(AddressKeySet::key_hash(key_type, &vec![2; size + 1]).is_err());
        }
    }

    #[test]
    fn should_hash_the_tag_the_threshold_the_count_and_each_key() {
        let keys = vec![
            hashed(KeyType::ML_DSA_65, 1),
            hashed(KeyType::SLH_DSA_SHA2_128S, 2),
        ];
        let key_set = set(1, keys.clone()).expect("expected a set");
        let mut message = vec![1, 2];
        message.push(5);
        message.extend_from_slice(&[1; 32]);
        message.push(8);
        message.extend_from_slice(&[2; 32]);
        let expected = tagged_hash(b"DASH_PLATFORM_P2PQSH", &message);
        assert_eq!(key_set.hashed_size(), message.len());
        assert_eq!(key_set.hash(), expected);
        assert_eq!(key_set.address(), PlatformAddress::P2pqsh(expected));
        // Not the plain hash of the same bytes with the tag in front of them.
        let mut prefixed = b"DASH_PLATFORM_P2PQSH".to_vec();
        prefixed.extend_from_slice(&message);
        assert_ne!(key_set.hash(), hash_single(&prefixed));
        assert_eq!(key_set.threshold(), 1);
        assert_eq!(key_set.keys(), keys.as_slice());

        // Another threshold, another order and another key type are other addresses.
        let other_threshold = set(2, keys.clone()).expect("expected a set");
        let other_order = set(1, vec![keys[1], keys[0]]).expect("expected a set");
        let other_type = set(1, vec![hashed(KeyType::SLH_DSA_SHA2_128S, 1), keys[1]]).unwrap();
        for other in [other_threshold, other_order, other_type] {
            assert_ne!(other.hash(), key_set.hash());
        }
    }

    /// The hash of a key and the address of a set are consensus. These are vectors for another
    /// implementation to check itself against, and a change to either hash fails here.
    #[test]
    fn should_keep_the_hash_of_a_key_and_the_address_of_a_set() {
        assert_eq!(
            hex::encode(
                AddressKeySet::key_hash(KeyType::SLH_DSA_SHA2_128S, &[9; 32])
                    .expect("expected a key hash")
            ),
            "03a8b9c07280e92334f6400293c9456050df5c0286250a70dc8a6c0437cd057f"
        );
        let key_set = set(
            1,
            vec![
                hashed(KeyType::ML_DSA_65, 1),
                hashed(KeyType::SLH_DSA_SHA2_128S, 2),
            ],
        )
        .expect("expected a set");
        assert_eq!(
            hex::encode(key_set.hash()),
            "659c3bde28fefe32627e3732f52083836de8e382f51a7e3def3eeee63d13ce04"
        );
    }

    #[test]
    fn should_hold_a_set_to_its_size_and_its_threshold() {
        let max = PlatformVersion::latest()
            .system_limits
            .max_p2pqsh_keys
            .expect("expected a limit at the latest version");
        let keys = |count: u8| -> Vec<AddressKeySetKey> {
            (0..count)
                .map(|index| hashed(KeyType::ML_DSA_65, index))
                .collect()
        };
        assert!(set(1, vec![]).is_err());
        assert!(set(1, keys(1)).is_ok());
        assert!(set(max, keys(max)).is_ok());
        assert!(set(1, keys(max + 1)).is_err());
        assert!(set(0, keys(3)).is_err());
        assert!(set(3, keys(3)).is_ok());
        assert!(set(4, keys(3)).is_err());
    }

    /// Classical keys number fewer than the threshold, so no spend is signed by classical
    /// keys alone.
    #[test]
    fn should_refuse_a_set_whose_classical_keys_could_spend_alone() {
        let ecdsa = |byte| hashed(KeyType::ECDSA_SECP256K1, byte);
        let ml_dsa = |byte| hashed(KeyType::ML_DSA_65, byte);
        // One classical and one post-quantum key, both required.
        assert!(set(2, vec![ecdsa(1), ml_dsa(2)]).is_ok());
        // Either of the two would do: the classical key alone spends.
        assert!(set(1, vec![ecdsa(1), ml_dsa(2)]).is_err());
        // Classical keys alone.
        assert!(set(1, vec![ecdsa(1)]).is_err());
        assert!(set(2, vec![ecdsa(1), ecdsa(2)]).is_err());
        // Two of three with two classical keys: those two would do.
        assert!(set(2, vec![ecdsa(1), ecdsa(2), ml_dsa(3)]).is_err());
        assert!(set(3, vec![ecdsa(1), ecdsa(2), ml_dsa(3)]).is_ok());
        // A post-quantum key with a post-quantum backup.
        assert!(set(1, vec![ml_dsa(1), hashed(KeyType::SLH_DSA_SHA2_128S, 2)]).is_ok());
    }

    #[test]
    fn should_not_be_a_set_before_the_address_type_exists() {
        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        assert!(matches!(
            AddressKeySet::new(1, vec![hashed(KeyType::ML_DSA_65, 1)], version_15),
            Err(ProtocolError::AddressWitnessError(_))
        ));
    }

    #[test]
    fn should_sign_and_verify_with_each_key_type_of_a_set() {
        for key_type in [
            KeyType::ML_DSA_65,
            KeyType::SLH_DSA_SHA2_128S,
            KeyType::ECDSA_SECP256K1,
        ] {
            let public_key = AddressKeySet::public_key_from_private_key(key_type, &SEED)
                .expect("expected a public key");
            assert_eq!(key(key_type, 7).key_type, key_type);
            let signature =
                AddressKeySet::sign(key_type, &SEED, b"message").expect("expected to sign");
            assert!(
                AddressKeySet::verify_signature(key_type, &public_key, b"message", &signature)
                    .is_ok(),
                "{key_type}"
            );
            assert!(AddressKeySet::verify_signature(
                key_type,
                &public_key,
                b"another message",
                &signature
            )
            .is_err());
            let other_key = AddressKeySet::public_key_from_private_key(key_type, &[8; 32])
                .expect("expected a public key");
            assert!(
                AddressKeySet::verify_signature(key_type, &other_key, b"message", &signature)
                    .is_err()
            );
        }
    }

    /// A signature made for a set is not a witness of the P2PQKH address of the same key,
    /// and a witness of that address is not a signature for a set.
    #[test]
    fn should_not_take_a_p2pqkh_witness_for_a_set_signature_or_the_reverse() {
        let public_key = AddressPublicKey::from_private_key(KeyType::ML_DSA_65, &SEED)
            .expect("expected a public key");
        let for_the_set =
            AddressKeySet::sign(KeyType::ML_DSA_65, &SEED, b"message").expect("expected to sign");
        for form in [
            P2pqkhWitnessForm::CarriesPublicKey,
            P2pqkhWitnessForm::CarriesPublicKeyToStore,
            P2pqkhWitnessForm::UsesStoredPublicKey,
        ] {
            assert!(public_key
                .verify_witness_signature(form, b"message", &for_the_set)
                .is_err());
            let for_the_address =
                AddressPublicKey::sign_witness(KeyType::ML_DSA_65, &SEED, form, b"message")
                    .expect("expected to sign");
            assert!(AddressKeySet::verify_signature(
                KeyType::ML_DSA_65,
                public_key.data().as_slice(),
                b"message",
                &for_the_address
            )
            .is_err());
        }
        // Nor the signature an identity key of the pair makes.
        let identity_signature = ml_dsa_65::sign(b"message", &SEED).expect("expected to sign");
        assert!(AddressKeySet::verify_signature(
            KeyType::ML_DSA_65,
            public_key.data().as_slice(),
            b"message",
            &identity_signature
        )
        .is_err());
    }

    /// An ECDSA key of a set signs the signing context in front of the signable bytes, so
    /// its signature is not the one a P2PKH witness or an identity key makes over the same
    /// bytes, and neither of those is a signature for a set.
    #[test]
    fn should_not_take_a_plain_ecdsa_signature_for_a_set_signature_or_the_reverse() {
        let public_key =
            AddressKeySet::public_key_from_private_key(KeyType::ECDSA_SECP256K1, &SEED)
                .expect("expected a public key");
        let plain = signer::sign(b"message", &SEED).expect("expected to sign");
        assert!(ecdsa::verify_data_signature(b"message", &plain, &public_key).is_ok());
        assert!(AddressKeySet::verify_signature(
            KeyType::ECDSA_SECP256K1,
            &public_key,
            b"message",
            &plain
        )
        .is_err());

        let for_the_set = AddressKeySet::sign(KeyType::ECDSA_SECP256K1, &SEED, b"message")
            .expect("expected to sign");
        assert!(ecdsa::verify_data_signature(b"message", &for_the_set, &public_key).is_err());
        assert_eq!(
            AddressKeySet::ecdsa_signed_size(7),
            b"DASH_PLATFORM_ADDRESS_SET".len() + 7
        );
    }
}
