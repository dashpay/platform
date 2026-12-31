//! The key set of a `P2pqsh` platform address, and the signatures that spend from one.
//!
//! A `P2pqsh` address is the tagged hash, as BIP-340 defines one and as a `P2pqkh` address is,
//! of a threshold, the number of keys, and for each key its key type and the hash of its public
//! key, under the tag `DASH_PLATFORM_P2PQSH`. The hash of a key is a tagged hash too, under
//! `DASH_PLATFORM_P2PQSH_KEY`. Both come from `dashcore-crypto`
//! (`dashcore_crypto::platform_address`), so a wallet computes an address with the code a node
//! checks it with; the tests below pin them at this level. A spend is authorized by the signatures of exactly
//! `threshold` keys of the set. It is what replaces `P2sh`, which on Platform only ever means a
//! multisig: there is no script.
//!
//! The address commits to the hash of each key and not to the key, so a spend reveals only the
//! keys that sign it: two of three ML-DSA-65 keys are 3,904 bytes of key and one hash, where
//! three keys would be 5,856.
//!
//! [`AddressKeySet::new`] holds a set to its rules, for a client deriving an address and for
//! the node verifying a spend alike:
//! - it holds from 1 to `max_p2pqsh_keys` keys, and its threshold is from 1 to its number of
//!   keys;
//! - it holds post-quantum keys only: `ML_DSA_65`, `SLH_DSA_SHA2_128S` and
//!   `ML_DSA_65_ECDSA_P384`, the composite of an ML-DSA-65 key and an ECDSA P-384 key whose
//!   signature verifies only if both halves do. A set of one key of each of two schemes with a
//!   threshold of one is a key with a backup of another scheme. A set holds no ECDSA P-384 key
//!   by itself;
//! - it holds no key twice. A key listed twice would sign twice, so one signer would meet a
//!   threshold of two;
//! - its largest witness fits in a state transition (`max_state_transition_size`): a threshold
//!   promises that any `threshold` keys of the set can spend, and credits sent to a set some
//!   `threshold` of whose keys sign a witness larger than that could never be spent by them.
//!   The largest witness is the one in which the `threshold` keys with the largest public key
//!   and signature sign and the others are given by their hashes, and its size is computed
//!   exactly from the sizes of the schemes and the encoding of the witness. The limit is read
//!   from the version tables, so the sets the check takes follow it. The check is on the
//!   witness alone: a set that passes it can still be too large to spend once the rest of a
//!   transfer (its inputs, its outputs, the witnesses of its other inputs) is added, so a
//!   wallet leaves room for those.
//!
//! A key of a set signs the signable bytes of its transition under a context string of its
//! scheme that names the set: [`P2PQSH_SIGNING_CONTEXT`] followed by the 32 byte hash of the
//! address of the set. A signature made for a set is therefore not a witness of the `P2pqkh`
//! address of the same key, nor a signature for another set holding the key, and a witness of
//! that address is not a signature for a set. Without the first, a co-signer who builds a
//! transition that also spends from a signer's own address could use the signature it was
//! handed for the set to spend from that address too. Without the second, a key held by two
//! sets that are both inputs of one transition would sign for both with one signature.

use crate::address_funds::address_public_key::{
    ml_dsa_65_ecdsa_p384_key_pair, scheme_sizes, validate_public_key_encoding,
};
use crate::address_funds::PlatformAddress;
use crate::identity::KeyType;
use crate::util::{ml_dsa_65, ml_dsa_65_ecdsa_p384, slh_dsa_sha2_128s};
use crate::ProtocolError;
use dashcore_crypto::platform_address::{P2pqshHash, P2pqshKeyHash};
use platform_version::version::PlatformVersion;
use std::collections::BTreeSet;

/// The size of the hash of a `P2pqsh` address, and of the hash of each key of its set.
pub const P2PQSH_HASH_SIZE: usize = 32;

/// The start of the context string a key of a set signs under. The context string is this
/// followed by the hash of the address of the set ([`AddressKeySet::sign`]), so that it names
/// the set.
pub const P2PQSH_SIGNING_CONTEXT: &[u8] = b"DASH_PLATFORM_ADDRESS_SET";

/// The size of the context string a key of a set signs under: [`P2PQSH_SIGNING_CONTEXT`] and
/// the hash of the address of the set, 57 bytes.
const SIGNING_CONTEXT_SIZE: usize = P2PQSH_SIGNING_CONTEXT.len() + P2PQSH_HASH_SIZE;

// FIPS 204 and FIPS 205 take a context string of at most 255 bytes, and so does the composite
// of RFC 10073.
const _: () = assert!(SIGNING_CONTEXT_SIZE <= 255);

/// The context string a key of the set of the address `address_hash` signs under, as the
/// context string of its scheme: [`P2PQSH_SIGNING_CONTEXT`] followed by `address_hash`. The one
/// place that builds it: [`AddressKeySet::sign`] and [`AddressKeySet::verify_signature`] both
/// take it from here.
fn signing_context(address_hash: &[u8; P2PQSH_HASH_SIZE]) -> Vec<u8> {
    [P2PQSH_SIGNING_CONTEXT, address_hash.as_slice()].concat()
}

/// The sizes of a key of a type a set may hold. Both are fixed for each scheme: a public key or
/// a signature of another size does not verify.
#[derive(Debug, Clone, Copy)]
struct KeySizes {
    /// The size of an encoded public key.
    public_key: usize,
    /// The size of a signature.
    signature: usize,
}

/// The sizes of an encoded public key and of a signature of `key_type`, or `None` when a
/// `P2pqsh` set may not hold a key of the type. A set holds the key types a `P2pqkh` address
/// may use, with the sizes they have there: the one table of them is the address's
/// (`scheme_sizes`), so the two address types cannot come to disagree. They are the
/// post-quantum signature keys, the composite of ML-DSA-65 with ECDSA P-384 among them, which
/// holds while either half holds: an ECDSA or a BLS key by itself does not stay secure against
/// a quantum computer, a key encapsulation key signs nothing, and a hash of a key is not a key.
const fn key_sizes(key_type: KeyType) -> Option<KeySizes> {
    match scheme_sizes(key_type) {
        Some((public_key, signature)) => Some(KeySizes {
            public_key,
            signature,
        }),
        None => None,
    }
}

fn key_type_not_allowed(key_type: KeyType) -> ProtocolError {
    ProtocolError::AddressWitnessError(format!(
        "a P2PQSH key set does not take a key of type {key_type}: it takes ML_DSA_65, SLH_DSA_SHA2_128S and ML_DSA_65_ECDSA_P384 keys"
    ))
}

/// The number of bytes the variable-length integer encoding of bincode, which state
/// transitions are encoded with (`PLATFORM_BINCODE_CONFIG`), takes for the length `len`: one
/// byte below 251, else a marker byte followed by the length as a `u16`, a `u32` or a `u64`.
pub(crate) const fn encoded_length_size(len: usize) -> usize {
    if len < 251 {
        1
    } else if len <= u16::MAX as usize {
        3
    } else if len <= u32::MAX as usize {
        5
    } else {
        9
    }
}

/// The encoded size of the head of a `P2pqsh` witness: the kind of witness (4) and the
/// threshold, one byte each. The number of keys follows, as a length.
const WITNESS_HEAD_SIZE: usize = 1 + 1;

/// The encoded size of a key of a `P2pqsh` witness that does not sign
/// (`P2pqshKeyWitness::Hash`): its variant and its key type, one byte each (bincode writes the
/// position of a variant as a length), and its key hash.
const HASH_KEY_WITNESS_SIZE: usize = 1 + 1 + P2PQSH_HASH_SIZE;

/// The encoded size of a key of a `P2pqsh` witness that signs (`P2pqshKeyWitness::Signature`),
/// for a key of `sizes`: its variant and its key type, one byte each, then its public key and
/// its signature, each behind its length. 5,269 bytes for an ML-DSA-65 key, 7,894 for an
/// SLH-DSA-SHA2-128s key and 5,414 for an ML-DSA-65 + ECDSA P-384 key.
const fn signing_key_witness_size(sizes: KeySizes) -> usize {
    1 + 1
        + encoded_length_size(sizes.public_key)
        + sizes.public_key
        + encoded_length_size(sizes.signature)
        + sizes.signature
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
/// its size, its threshold, its key types and its largest witness are within the rules, and
/// it holds no key twice.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AddressKeySet {
    threshold: u8,
    keys: Vec<AddressKeySetKey>,
    /// The hash of the address, computed by [`Self::new`]: the library refuses a set of more
    /// keys than a byte counts, so the hash is taken where an error can be returned, and
    /// [`Self::hash`] is a read.
    hash: [u8; P2PQSH_HASH_SIZE],
}

impl AddressKeySet {
    /// Whether a set may hold a key of `key_type`: `ML_DSA_65`, `SLH_DSA_SHA2_128S` and
    /// `ML_DSA_65_ECDSA_P384`.
    pub const fn is_allowed_key_type(key_type: KeyType) -> bool {
        key_sizes(key_type).is_some()
    }

    /// The set of `threshold` and `keys`.
    ///
    /// The keys stay in the order given: the order is part of the address.
    ///
    /// # Errors
    /// `AddressWitnessError` when the set is not one an address can be spent from:
    /// - it holds no key, or more than `max_p2pqsh_keys`;
    /// - the threshold is zero or more than the number of keys;
    /// - a key is of a type a set may not hold;
    /// - it holds a key, the same key type and key hash, more than once;
    /// - its largest witness, encoded, is larger than `max_state_transition_size`, so some
    ///   `threshold` of its keys could never spend its credits. A set that passes this can
    ///   still be too large to spend once the rest of a transfer is added: a wallet leaves room
    ///   for that.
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
        // The key types first: they give the sizes the largest witness is made of.
        let witness_size = Self::largest_witness_size(threshold, &keys)?;
        let mut seen = BTreeSet::new();
        if let Some(key) = keys.iter().find(|key| !seen.insert(*key)) {
            return Err(ProtocolError::AddressWitnessError(format!(
                "a P2PQSH key set holds the {} key of hash {} more than once: a key of a set counts once",
                key.key_type,
                hex::encode(key.key_hash)
            )));
        }
        // A limit a `usize` cannot hold refuses no set, so this never refuses a set whose
        // witness fits.
        let max_size = usize::try_from(platform_version.system_limits.max_state_transition_size)
            .unwrap_or(usize::MAX);
        if witness_size > max_size {
            return Err(ProtocolError::AddressWitnessError(format!(
                "a P2PQSH key set of threshold {threshold} has a largest witness of {witness_size} bytes, more than a state transition holds ({max_size} bytes): some {threshold} of its keys could never spend its credits"
            )));
        }
        let hash = Self::hash_of_keys(threshold, &keys)?;
        Ok(Self {
            threshold,
            keys,
            hash,
        })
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

    /// The encoded size of the largest witness of the set of `threshold` and `keys`, as a
    /// state transition encodes it: the one in which the `threshold` keys with the largest
    /// public key and signature sign and the others are given by their hashes. A threshold
    /// promises that any `threshold` keys of the set can spend, and these are the keys whose
    /// witness is the largest.
    ///
    /// ```text
    /// 2 + length_size(key_count)
    ///   + the sum of the threshold largest signing_size(key) of the keys
    ///   + (key_count - threshold) * 34
    ///
    /// signing_size(key) = 2 + length_size(public_key_size) + public_key_size
    ///                       + length_size(signature_size) + signature_size
    /// length_size(n)    = 1 below 251, 3 to 65,535, 5 to 2^32 - 1, else 9
    /// ```
    ///
    /// Exact: it is the size of the witness those keys sign, so it is never more than the size
    /// of a witness of the set that verifies, and no witness of the set that verifies is
    /// larger: a witness that verifies has exactly `threshold` keys that sign, the public key
    /// and the signature of each scheme have one size, and every other part of the witness has
    /// one size too. `threshold` is taken at most at the number of keys.
    ///
    /// # Errors
    /// `AddressWitnessError` when a key is of a type a set may not hold, which has no size.
    fn largest_witness_size(
        threshold: u8,
        keys: &[AddressKeySetKey],
    ) -> Result<usize, ProtocolError> {
        Self::largest_witness_size_for_types(threshold, keys.iter().map(|key| key.key_type))
    }

    /// A split declaration carries the key types but omits the hashes. Sizes depend only
    /// on those types, so the same legacy witness bound applies before the witness arrives.
    pub(crate) fn largest_witness_size_for_types(
        threshold: u8,
        key_types: impl Iterator<Item = KeyType>,
    ) -> Result<usize, ProtocolError> {
        let mut signing_sizes = key_types
            .map(|key_type| {
                key_sizes(key_type)
                    .map(signing_key_witness_size)
                    .ok_or_else(|| key_type_not_allowed(key_type))
            })
            .collect::<Result<Vec<usize>, ProtocolError>>()?;
        // The largest first.
        signing_sizes.sort_unstable_by(|a, b| b.cmp(a));
        let key_count = signing_sizes.len();
        let signers = usize::from(threshold).min(key_count);
        // A set holds at most `max_p2pqsh_keys` keys, a byte, of under 8,000 bytes each, so
        // no sum here comes near overflowing.
        let signing: usize = signing_sizes.iter().take(signers).sum();
        Ok(WITNESS_HEAD_SIZE
            + encoded_length_size(key_count)
            + signing
            + (key_count - signers) * HASH_KEY_WITNESS_SIZE)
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
    /// `DASH_PLATFORM_P2PQSH_KEY`, of the number of the key type as one byte followed by the
    /// encoded public key. For a key handed in from outside, as when a client builds a set
    /// from the public keys of its members.
    ///
    /// # Errors
    /// `AddressWitnessError` when a set may not hold the key type, when `public_key` does not
    /// have the size of an encoded public key of the type, or when it is not one: the last 49
    /// bytes of an `ML_DSA_65_ECDSA_P384` key must be a compressed point of the P-384 curve. A
    /// malformed key never signs, so a set holding one could be left unable to meet its
    /// threshold.
    pub fn key_hash(
        key_type: KeyType,
        public_key: &[u8],
    ) -> Result<[u8; P2PQSH_HASH_SIZE], ProtocolError> {
        let key_hash = Self::key_hash_of_size(key_type, public_key)?;
        validate_public_key_encoding(key_type, public_key)?;
        Ok(key_hash)
    }

    /// [`Self::key_hash`] with `public_key` held to its size alone: for the key a witness
    /// reveals, on a node, which is read, and refused when it is malformed, where its
    /// signature is verified.
    ///
    /// # Errors
    /// `AddressWitnessError` when a set may not hold the key type, or when `public_key` does
    /// not have the size of an encoded public key of the type.
    pub(crate) fn key_hash_of_size(
        key_type: KeyType,
        public_key: &[u8],
    ) -> Result<[u8; P2PQSH_HASH_SIZE], ProtocolError> {
        let public_key_size = key_sizes(key_type)
            .ok_or_else(|| key_type_not_allowed(key_type))?
            .public_key;
        if public_key.len() != public_key_size {
            return Err(ProtocolError::AddressWitnessError(format!(
                "the public key is {} bytes, a {key_type} public key is {public_key_size} bytes",
                public_key.len()
            )));
        }
        Ok(P2pqshKeyHash::from_public_key(key_type as u8, public_key).to_byte_array())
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

    /// The hash of the address of this set: the tagged hash, under `DASH_PLATFORM_P2PQSH`, of
    /// the threshold as one byte, the number of keys as one byte, and for each key the number
    /// of its key type as one byte followed by its key hash.
    pub fn hash(&self) -> [u8; P2PQSH_HASH_SIZE] {
        self.hash
    }

    /// The hash of the address of the set of `threshold` and `keys`, as [`Self::hash`] gives
    /// it, with the set held to no rule. The builder of a witness signs under it
    /// (`AddressWitness::p2pqsh_from_keys`), which does not hold a set to its rules: a witness
    /// of a set that breaks them does not verify.
    ///
    /// # Errors
    /// `AddressWitnessError` when there are more keys than the byte that counts them holds.
    pub(crate) fn hash_of_keys(
        threshold: u8,
        keys: &[AddressKeySetKey],
    ) -> Result<[u8; P2PQSH_HASH_SIZE], ProtocolError> {
        let keys: Vec<(u8, P2pqshKeyHash)> = keys
            .iter()
            .map(|key| {
                (
                    key.key_type as u8,
                    P2pqshKeyHash::from_byte_array(key.key_hash),
                )
            })
            .collect();
        P2pqshHash::from_key_hashes(threshold, &keys)
            .map(|hash| hash.to_byte_array())
            .map_err(|error| {
                ProtocolError::AddressWitnessError(format!(
                    "a P2PQSH key set of {} keys has no address: its number of keys is hashed as one byte ({error})",
                    error.0
                ))
            })
    }

    /// The `P2pqsh` address of this set.
    pub fn address(&self) -> PlatformAddress {
        PlatformAddress::P2pqsh(self.hash())
    }

    /// The encoded public key of the key pair `private_key` generates for `key_type`, in the
    /// form a set hashes it. The private key is 32 bytes, or for an `ML_DSA_65_ECDSA_P384` key
    /// 80: the ML-DSA-65 seed, then the P-384 scalar.
    ///
    /// # Errors
    /// `AddressWitnessError` when a set may not hold the key type or the P-384 scalar of an
    /// `ML_DSA_65_ECDSA_P384` private key is not one of the curve. A private key of the wrong
    /// size is `PrivateKeySizeError` for the 32 byte key types and `PrivateKeyWrongSizeError`,
    /// which names the 80 bytes expected, for `ML_DSA_65_ECDSA_P384`.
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
            KeyType::ML_DSA_65_ECDSA_P384 => {
                Ok(ml_dsa_65_ecdsa_p384_key_pair(private_key)?.public_key())
            }
            KeyType::ECDSA_SECP256K1
            | KeyType::BLS12_381
            | KeyType::ECDSA_HASH160
            | KeyType::BIP13_SCRIPT_HASH
            | KeyType::EDDSA_25519_HASH160
            | KeyType::ML_KEM_768
            | KeyType::ML_KEM_1024
            | KeyType::ML_KEM_768_ECDH_P384
            | KeyType::ML_DSA_65_HASH256
            | KeyType::ML_DSA_65_ECDSA_P384_HASH256
            | KeyType::ECDSA_P384
            | KeyType::ML_DSA_44 => Err(key_type_not_allowed(key_type)),
        }
    }

    /// Signs `data` as a key of the set of the address `address_hash`, with the key pair
    /// `private_key` generates for `key_type` ([`Self::public_key_from_private_key`] says what
    /// size it has), under the context string that names the set: [`P2PQSH_SIGNING_CONTEXT`]
    /// followed by `address_hash`. The signature is deterministic, and verifies for that set
    /// alone.
    ///
    /// # Errors
    /// `AddressWitnessError` when a set may not hold the key type or signing fails, and the
    /// error [`Self::public_key_from_private_key`] gives for a private key of the wrong size.
    pub fn sign(
        key_type: KeyType,
        private_key: &[u8],
        address_hash: &[u8; P2PQSH_HASH_SIZE],
        data: &[u8],
    ) -> Result<Vec<u8>, ProtocolError> {
        let context = signing_context(address_hash);
        match key_type {
            KeyType::ML_DSA_65 => ml_dsa_65::sign_with_context(
                data,
                ml_dsa_65::seed_from_private_key(private_key)?,
                &context,
            )
            .map_err(|e| ProtocolError::AddressWitnessError(e.to_string())),
            KeyType::SLH_DSA_SHA2_128S => slh_dsa_sha2_128s::sign_with_context(
                data,
                slh_dsa_sha2_128s::seed_from_private_key(private_key)?,
                &context,
            )
            .map_err(|e| ProtocolError::AddressWitnessError(e.to_string())),
            KeyType::ML_DSA_65_ECDSA_P384 => ml_dsa_65_ecdsa_p384_key_pair(private_key)?
                .sign_under_context(data, &context)
                .map_err(|e| ProtocolError::AddressWitnessError(e.to_string())),
            KeyType::ECDSA_SECP256K1
            | KeyType::BLS12_381
            | KeyType::ECDSA_HASH160
            | KeyType::BIP13_SCRIPT_HASH
            | KeyType::EDDSA_25519_HASH160
            | KeyType::ML_KEM_768
            | KeyType::ML_KEM_1024
            | KeyType::ML_KEM_768_ECDH_P384
            | KeyType::ML_DSA_65_HASH256
            | KeyType::ML_DSA_65_ECDSA_P384_HASH256
            | KeyType::ECDSA_P384
            | KeyType::ML_DSA_44 => Err(key_type_not_allowed(key_type)),
        }
    }

    /// Verifies that `signature` is the signature of a key of the set of the address
    /// `address_hash` over `data`, made by the owner of `public_key` of `key_type`: a
    /// signature made under the context string that names that set ([`Self::sign`]).
    ///
    /// # Errors
    /// `AddressWitnessError` when a set may not hold the key type, the key or the signature
    /// is not well formed, or the signature does not verify under the context string of the
    /// set.
    pub fn verify_signature(
        key_type: KeyType,
        public_key: &[u8],
        address_hash: &[u8; P2PQSH_HASH_SIZE],
        data: &[u8],
        signature: &[u8],
    ) -> Result<(), ProtocolError> {
        let context = signing_context(address_hash);
        match key_type {
            KeyType::ML_DSA_65 => {
                ml_dsa_65::verify_data_signature_with_context(data, signature, public_key, &context)
                    .map_err(|e| ProtocolError::AddressWitnessError(e.to_string()))
            }
            KeyType::SLH_DSA_SHA2_128S => slh_dsa_sha2_128s::verify_data_signature_with_context(
                data, signature, public_key, &context,
            )
            .map_err(|e| ProtocolError::AddressWitnessError(e.to_string())),
            // The context string is inside the message both halves sign, so both name the set.
            KeyType::ML_DSA_65_ECDSA_P384 => {
                ml_dsa_65_ecdsa_p384::verify_data_signature_under_context(
                    data, signature, public_key, &context,
                )
                .map_err(|e| ProtocolError::AddressWitnessError(e.to_string()))
            }
            KeyType::ECDSA_SECP256K1
            | KeyType::BLS12_381
            | KeyType::ECDSA_HASH160
            | KeyType::BIP13_SCRIPT_HASH
            | KeyType::EDDSA_25519_HASH160
            | KeyType::ML_KEM_768
            | KeyType::ML_KEM_1024
            | KeyType::ML_KEM_768_ECDH_P384
            | KeyType::ML_DSA_65_HASH256
            | KeyType::ML_DSA_65_ECDSA_P384_HASH256
            | KeyType::ECDSA_P384
            | KeyType::ML_DSA_44 => Err(key_type_not_allowed(key_type)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address_funds::{
        AddressPublicKey, AddressWitness, P2pqkhWitnessForm, P2pqshKeyWitness, P2pqshSigningKey,
    };
    use crate::util::hash::hash_single;
    use platform_serialization::PLATFORM_BINCODE_CONFIG;
    use platform_value::{BinaryData, Bytes32};

    const SEED: [u8; 32] = [7; 32];

    /// The hash of the address of a set the test signs for.
    const ADDRESS_HASH: [u8; 32] = [3; 32];

    /// The private key of a key of `key_type` made of the byte `seed`: 80 bytes for an
    /// ML_DSA_65_ECDSA_P384 key, the seed and then the scalar, and 32 for the others.
    fn private_key(key_type: KeyType, seed: u8) -> Vec<u8> {
        let size = if key_type == KeyType::ML_DSA_65_ECDSA_P384 {
            ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE
        } else {
            32
        };
        vec![seed; size]
    }

    fn key(key_type: KeyType, seed: u8) -> AddressKeySetKey {
        let public_key =
            AddressKeySet::public_key_from_private_key(key_type, &private_key(key_type, seed))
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
    fn should_allow_the_post_quantum_signature_schemes_only() {
        use strum::IntoEnumIterator;
        let allowed: Vec<KeyType> = KeyType::iter()
            .filter(|key_type| AddressKeySet::is_allowed_key_type(*key_type))
            .collect();
        assert_eq!(
            allowed,
            [
                KeyType::ML_DSA_65,
                KeyType::SLH_DSA_SHA2_128S,
                KeyType::ML_DSA_65_ECDSA_P384
            ]
        );
        // The key types an address may use by itself and those a set may hold are one table.
        for key_type in KeyType::iter() {
            assert_eq!(
                AddressKeySet::is_allowed_key_type(key_type),
                AddressPublicKey::is_allowed_key_type(key_type),
                "{key_type}"
            );
        }
        for key_type in KeyType::iter().filter(|key_type| !allowed.contains(key_type)) {
            assert!(AddressKeySet::key_hash(key_type, &[1; 33]).is_err());
            assert!(AddressKeySet::sign(key_type, &SEED, &ADDRESS_HASH, b"message").is_err());
            assert!(AddressKeySet::public_key_from_private_key(key_type, &SEED).is_err());
            assert!(AddressKeySet::verify_signature(
                key_type,
                &[1; 33],
                &ADDRESS_HASH,
                b"message",
                &[1; 65]
            )
            .is_err());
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
        let composite = AddressKeySet::public_key_from_private_key(
            KeyType::ML_DSA_65_ECDSA_P384,
            &private_key(KeyType::ML_DSA_65_ECDSA_P384, 7),
        )
        .expect("expected a public key");
        for (key_type, key) in [
            (KeyType::ML_DSA_65, vec![2; 1952]),
            (KeyType::SLH_DSA_SHA2_128S, vec![2; 32]),
            (KeyType::ML_DSA_65_ECDSA_P384, composite),
        ] {
            let size = key.len();
            assert!(AddressKeySet::key_hash(key_type, &key).is_ok());
            assert!(AddressKeySet::key_hash(key_type, &key[..size - 1]).is_err());
            assert!(AddressKeySet::key_hash(key_type, &[key.as_slice(), &[2]].concat()).is_err());
        }
    }

    /// A composite key whose last 49 bytes are no compressed point of the P-384 curve never
    /// signs, so a set holding it could be left unable to meet its threshold. A client that
    /// builds a set from the public keys of its members is refused the hash of such a key, and
    /// so is the builder of a witness; a node, which hashes the key a witness reveals and then
    /// verifies its signature, holds it to its size alone.
    #[test]
    fn should_refuse_the_hash_of_a_composite_key_whose_p384_half_is_no_point() {
        const COMPOSITE: KeyType = KeyType::ML_DSA_65_ECDSA_P384;
        let well_formed =
            AddressKeySet::public_key_from_private_key(COMPOSITE, &private_key(COMPOSITE, 7))
                .expect("expected a public key");
        let mut malformed = well_formed.clone();
        malformed[1952] = 0x04;

        let key_hash = AddressKeySet::key_hash(COMPOSITE, &well_formed).expect("expected a hash");
        let error = AddressKeySet::key_hash(COMPOSITE, &malformed)
            .expect_err("expected the malformed key to be refused");
        assert!(
            matches!(
                &error,
                ProtocolError::AddressWitnessError(message)
                    if message.contains("is not an ML_DSA_65_ECDSA_P384 public key")
            ),
            "{error}"
        );
        // One of two: the ML-DSA-65 key signs. The builder still checks the public key
        // supplied for the non-signing member before committing to its hash.
        let ml_dsa_private_key = private_key(KeyType::ML_DSA_65, 1);
        for (member, built) in [(&well_formed, true), (&malformed, false)] {
            let witness = AddressWitness::p2pqsh_from_keys(
                1,
                &[
                    (
                        KeyType::ML_DSA_65,
                        P2pqshSigningKey::PrivateKey(&ml_dsa_private_key),
                    ),
                    (COMPOSITE, P2pqshSigningKey::PublicKey(member)),
                ],
                b"signable",
            );
            assert_eq!(witness.is_ok(), built);
        }

        assert_eq!(
            AddressKeySet::key_hash_of_size(COMPOSITE, &well_formed).expect("expected a hash"),
            key_hash
        );
        assert!(AddressKeySet::key_hash_of_size(COMPOSITE, &malformed).is_ok());
        assert!(AddressKeySet::key_hash_of_size(COMPOSITE, &malformed[..2000]).is_err());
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
        // The hash a witness builder signs under, of the same threshold and keys.
        assert_eq!(AddressKeySet::hash_of_keys(1, &keys).unwrap(), expected);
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
        // More keys than a byte counts have no address.
        assert!(AddressKeySet::hash_of_keys(1, &[hashed(KeyType::ML_DSA_65, 1); 256]).is_err());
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
        // The ML-DSA-65 + ECDSA P-384 key of the private key of 80 bytes `0x07`.
        assert_eq!(
            hex::encode(key(KeyType::ML_DSA_65_ECDSA_P384, 7).key_hash),
            "a7aa9ef35c40a64de2e954af60d89337de11c6a9561aadf65534235e185e770a"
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
        // As many keys as a set holds, with a threshold whose largest witness fits.
        assert!(set(1, keys(max)).is_ok());
        assert!(set(1, keys(max + 1)).is_err());
        assert!(set(0, keys(3)).is_err());
        assert!(set(3, keys(3)).is_ok());
        assert!(set(4, keys(3)).is_err());
    }

    /// A set holds no ECDSA_SECP256K1 key, whatever its threshold and whatever other keys it
    /// holds, and a set holding one has no key hash and no signature for it either.
    #[test]
    fn should_refuse_a_set_holding_an_ecdsa_secp256k1_key() {
        let ecdsa = |byte| hashed(KeyType::ECDSA_SECP256K1, byte);
        let ml_dsa = |byte| hashed(KeyType::ML_DSA_65, byte);
        for (threshold, keys) in [
            (1, vec![ecdsa(1)]),
            (1, vec![ecdsa(1), ml_dsa(2)]),
            (2, vec![ecdsa(1), ml_dsa(2)]),
            (2, vec![ml_dsa(1), ml_dsa(2), ecdsa(3)]),
            (3, vec![ecdsa(1), ecdsa(2), ml_dsa(3)]),
        ] {
            assert!(
                matches!(
                    set(threshold, keys),
                    Err(ProtocolError::AddressWitnessError(_))
                ),
                "threshold {threshold}"
            );
        }
        // A compressed secp256k1 key of 33 bytes is not a key a set hashes or signs with.
        assert!(AddressKeySet::key_hash(KeyType::ECDSA_SECP256K1, &[2; 33]).is_err());
        assert!(
            AddressKeySet::sign(KeyType::ECDSA_SECP256K1, &SEED, &ADDRESS_HASH, b"message")
                .is_err()
        );
        // A post-quantum key with a backup of the other post-quantum scheme.
        assert!(set(1, vec![ml_dsa(1), hashed(KeyType::SLH_DSA_SHA2_128S, 2)]).is_ok());
    }

    /// A set holds no ML_DSA_44 key, as a `P2pqkh` address takes none: the ML-DSA parameter set
    /// of addresses is ML-DSA-65. A set holding one is refused, whatever else it holds.
    #[test]
    fn should_refuse_an_ml_dsa_44_key() {
        let ml_dsa_44 = |byte| hashed(KeyType::ML_DSA_44, byte);
        let ml_dsa = |byte| hashed(KeyType::ML_DSA_65, byte);
        for (threshold, keys) in [
            (1, vec![ml_dsa_44(1)]),
            (1, vec![ml_dsa(1), ml_dsa_44(2)]),
            (2, vec![ml_dsa_44(1), ml_dsa(2)]),
        ] {
            assert!(
                matches!(
                    set(threshold, keys),
                    Err(ProtocolError::AddressWitnessError(_))
                ),
                "threshold {threshold}"
            );
        }
        assert!(!AddressKeySet::is_allowed_key_type(KeyType::ML_DSA_44));
        assert!(AddressKeySet::key_hash(KeyType::ML_DSA_44, &[2; 1312]).is_err());
        assert!(AddressKeySet::sign(KeyType::ML_DSA_44, &SEED, &ADDRESS_HASH, b"message").is_err());
        assert!(AddressKeySet::public_key_from_private_key(KeyType::ML_DSA_44, &SEED).is_err());
        assert!(AddressKeySet::verify_signature(
            KeyType::ML_DSA_44,
            &[2; 1312],
            &ADDRESS_HASH,
            b"message",
            &[1; 2420]
        )
        .is_err());
    }

    /// A set holds an ECDSA P-384 key only as the second half of a composite key: a P-384 key
    /// by itself is a classical key, and a set holding one is refused, whatever else it holds.
    #[test]
    fn should_hold_a_composite_key_and_refuse_an_ecdsa_p384_key_by_itself() {
        let p384 = |byte| hashed(KeyType::ECDSA_P384, byte);
        let composite = |byte| hashed(KeyType::ML_DSA_65_ECDSA_P384, byte);
        let ml_dsa = |byte| hashed(KeyType::ML_DSA_65, byte);
        for (threshold, keys) in [
            (1, vec![p384(1)]),
            (1, vec![p384(1), composite(2)]),
            (2, vec![ml_dsa(1), p384(2)]),
        ] {
            assert!(
                matches!(
                    set(threshold, keys),
                    Err(ProtocolError::AddressWitnessError(_))
                ),
                "threshold {threshold}"
            );
        }
        assert!(AddressKeySet::key_hash(KeyType::ECDSA_P384, &[2; 49]).is_err());
        assert!(
            AddressKeySet::sign(KeyType::ECDSA_P384, &[7; 48], &ADDRESS_HASH, b"message").is_err()
        );

        // A composite key by itself, beside keys of the other schemes, and as every key.
        assert!(set(1, vec![composite(1)]).is_ok());
        assert!(set(
            2,
            vec![
                composite(1),
                ml_dsa(2),
                hashed(KeyType::SLH_DSA_SHA2_128S, 3)
            ]
        )
        .is_ok());
        assert!(set(2, vec![composite(1), composite(2), composite(3)]).is_ok());
        // The key type is inside the hash of the set: the same key hash under the type of the
        // composite and under the type of its first half are two sets.
        assert_ne!(
            set(1, vec![composite(1)]).unwrap().hash(),
            set(1, vec![ml_dsa(1)]).unwrap().hash()
        );
    }

    /// A key listed twice would sign twice: one signer would meet a threshold of two. The
    /// same key type and key hash is the same key, wherever it stands in the set.
    #[test]
    fn should_refuse_a_set_holding_a_key_twice() {
        let twice = key(KeyType::ML_DSA_65, 1);
        let other = key(KeyType::ML_DSA_65, 2);
        for (threshold, keys) in [
            (2, vec![twice, twice]),
            (1, vec![twice, twice]),
            (2, vec![twice, other, twice]),
            (1, vec![other, hashed(KeyType::SLH_DSA_SHA2_128S, 3), other]),
        ] {
            let error = set(threshold, keys).expect_err("expected the set to be refused");
            assert!(
                matches!(
                    &error,
                    ProtocolError::AddressWitnessError(message) if message.contains("more than once")
                ),
                "{error}"
            );
        }
        // The same keys once each are a set, in the order given.
        let key_set = set(2, vec![other, twice]).expect("expected a set");
        assert_eq!(key_set.keys(), [other, twice]);
    }

    /// The largest serialized state transition, and the most keys a set holds, at the latest
    /// version.
    fn latest_limits() -> (usize, u8) {
        let system_limits = &PlatformVersion::latest().system_limits;
        let max_size = usize::try_from(system_limits.max_state_transition_size)
            .expect("expected the limit to fit in a usize");
        let max_keys = system_limits
            .max_p2pqsh_keys
            .expect("expected a limit at the latest version");
        (max_size, max_keys)
    }

    /// The sizes of an encoded public key and of a signature of `key_type`, from its scheme.
    fn scheme_sizes(key_type: KeyType) -> (usize, usize) {
        match key_type {
            KeyType::ML_DSA_65 => (ml_dsa_65::PUBLIC_KEY_SIZE, ml_dsa_65::SIGNATURE_SIZE),
            KeyType::SLH_DSA_SHA2_128S => (
                slh_dsa_sha2_128s::PUBLIC_KEY_SIZE,
                slh_dsa_sha2_128s::SIGNATURE_SIZE,
            ),
            KeyType::ML_DSA_65_ECDSA_P384 => (
                ml_dsa_65_ecdsa_p384::PUBLIC_KEY_SIZE,
                ml_dsa_65_ecdsa_p384::SIGNATURE_SIZE,
            ),
            other => panic!("a set does not hold a key of type {other}"),
        }
    }

    /// The size of the witness of `threshold` in which keys of the types `signers` sign and
    /// keys of the types `hashes` are given by their hashes, encoded as a state transition
    /// encodes it. Its bytes are zeros: the size of a witness does not depend on them.
    fn encoded_witness_size(threshold: u8, signers: &[KeyType], hashes: &[KeyType]) -> usize {
        let keys = signers
            .iter()
            .map(|key_type| {
                let (public_key_size, signature_size) = scheme_sizes(*key_type);
                P2pqshKeyWitness::Signature {
                    key_type: *key_type,
                    public_key: BinaryData::new(vec![0; public_key_size]),
                    signature: BinaryData::new(vec![0; signature_size]),
                }
            })
            .chain(hashes.iter().map(|key_type| P2pqshKeyWitness::Hash {
                key_type: *key_type,
                key_hash: Bytes32::new([0; 32]),
            }))
            .collect();
        let witness = AddressWitness::P2pqsh { threshold, keys };
        bincode::encode_to_vec(&witness, PLATFORM_BINCODE_CONFIG)
            .expect("expected to encode the witness")
            .len()
    }

    /// Asserts that `result`, the set `name` describes, was built when every witness of the
    /// set fits in a state transition, and refused for its largest witness when one does not.
    fn assert_built_exactly_when_every_witness_fits(
        result: Result<AddressKeySet, ProtocolError>,
        every_witness_fits: bool,
        name: &str,
    ) {
        match result {
            Ok(_) => assert!(
                every_witness_fits,
                "{name} was built, though a witness of it does not fit"
            ),
            Err(error) => {
                assert!(
                    !every_witness_fits,
                    "{name} was refused, though every witness of it fits: {error}"
                );
                assert!(
                    matches!(
                        &error,
                        ProtocolError::AddressWitnessError(message)
                            if message.contains("largest witness")
                    ),
                    "{name}: {error}"
                );
            }
        }
    }

    /// A set of keys of one scheme, of each number of keys a set may hold and each threshold,
    /// is built exactly when its witness fits in a state transition. Every witness of such a
    /// set has one size: `threshold` keys of the scheme sign and the others are given by their
    /// hashes. The witness is encoded as a state transition encodes it, and the limits are read
    /// from the version tables, so this holds whichever limit a set reaches first, the size or
    /// the number of keys.
    #[test]
    fn should_refuse_a_set_of_one_scheme_exactly_when_its_witness_does_not_fit() {
        let (max_size, max_keys) = latest_limits();
        for key_type in [
            KeyType::ML_DSA_65,
            KeyType::SLH_DSA_SHA2_128S,
            KeyType::ML_DSA_65_ECDSA_P384,
        ] {
            for key_count in 1..=max_keys {
                let keys: Vec<AddressKeySetKey> = (0..key_count)
                    .map(|index| hashed(key_type, index))
                    .collect();
                for threshold in 1..=key_count {
                    let witness_size = encoded_witness_size(
                        threshold,
                        &vec![key_type; usize::from(threshold)],
                        &vec![key_type; usize::from(key_count - threshold)],
                    );
                    assert_built_exactly_when_every_witness_fits(
                        set(threshold, keys.clone()),
                        witness_size <= max_size,
                        &format!("{threshold} of {key_count} {key_type}"),
                    );
                }
            }
        }
    }

    /// A threshold promises that any `threshold` keys of a set can spend. A set of keys of
    /// two schemes, for each pair of the schemes a set may hold, of each number of keys of each
    /// scheme and each threshold, is built exactly when the witness of every choice of
    /// `threshold` signers fits in a state transition, from as many keys of the first scheme as
    /// can sign to as many of the second.
    /// Some of these sets fit when the cheapest of their keys sign and not when the costliest
    /// do, as 3 of 4 with two keys of each scheme would at 20,480 bytes: they are refused. Whether
    /// the latest limit has such a set depends on the table; the next test makes one at any limit.
    #[test]
    fn should_refuse_a_set_of_two_schemes_unless_every_witness_of_it_fits() {
        const ML_DSA: KeyType = KeyType::ML_DSA_65;
        const SLH_DSA: KeyType = KeyType::SLH_DSA_SHA2_128S;
        const COMPOSITE: KeyType = KeyType::ML_DSA_65_ECDSA_P384;
        let (max_size, max_keys) = latest_limits();
        for (first, second) in [(ML_DSA, SLH_DSA), (ML_DSA, COMPOSITE), (COMPOSITE, SLH_DSA)] {
            for first_count in 1..max_keys {
                for second_count in 1..=max_keys - first_count {
                    let key_count = first_count + second_count;
                    let keys: Vec<AddressKeySetKey> = (0..first_count)
                        .map(|index| hashed(first, index))
                        .chain((0..second_count).map(|index| hashed(second, index)))
                        .collect();
                    for threshold in 1..=key_count {
                        // The size of the witness each number of keys of the second scheme
                        // that can sign signs, with as many keys of the first as the
                        // threshold needs besides.
                        let witness_sizes: Vec<usize> = (threshold.saturating_sub(first_count)
                            ..=threshold.min(second_count))
                            .map(|second_signers| {
                                let first_signers = threshold - second_signers;
                                let signers = [
                                    vec![second; usize::from(second_signers)],
                                    vec![first; usize::from(first_signers)],
                                ]
                                .concat();
                                let hashes = [
                                    vec![second; usize::from(second_count - second_signers)],
                                    vec![first; usize::from(first_count - first_signers)],
                                ]
                                .concat();
                                encoded_witness_size(threshold, &signers, &hashes)
                            })
                            .collect();
                        let every_witness_fits = witness_sizes.iter().all(|size| *size <= max_size);
                        let name = format!(
                            "{threshold} of {first_count} {first} and {second_count} {second} keys"
                        );
                        assert_built_exactly_when_every_witness_fits(
                            set(threshold, keys.clone()),
                            every_witness_fits,
                            &name,
                        );
                    }
                }
            }
        }
    }

    /// The set of the review that found the rule: 3 of 4, two ML-DSA-65 and two SLH-DSA keys.
    /// At a limit its cheapest witness fits and its costliest does not, it is refused, so that
    /// losing one ML-DSA key cannot strand its credits; at a limit its costliest witness fits,
    /// it is built. The limits are the two witness sizes, so the test holds whatever the table.
    #[test]
    fn should_refuse_a_set_whose_cheapest_witness_fits_and_costliest_does_not() {
        const ML_DSA: KeyType = KeyType::ML_DSA_65;
        const SLH_DSA: KeyType = KeyType::SLH_DSA_SHA2_128S;
        let keys = vec![
            hashed(ML_DSA, 0),
            hashed(ML_DSA, 1),
            hashed(SLH_DSA, 0),
            hashed(SLH_DSA, 1),
        ];
        let cheapest = encoded_witness_size(3, &[ML_DSA, ML_DSA, SLH_DSA], &[SLH_DSA]);
        let costliest = encoded_witness_size(3, &[SLH_DSA, SLH_DSA, ML_DSA], &[ML_DSA]);
        assert!(cheapest < costliest);
        let at_limit = |limit: usize| {
            let mut platform_version = PlatformVersion::latest().clone();
            platform_version.system_limits.max_state_transition_size =
                u64::try_from(limit).expect("expected the size to fit in a u64");
            AddressKeySet::new(3, keys.clone(), &platform_version)
        };
        assert!(
            at_limit(cheapest).is_err(),
            "built though one witness cannot fit"
        );
        assert!(
            at_limit(costliest - 1).is_err(),
            "built though one witness cannot fit"
        );
        assert!(
            at_limit(costliest).is_ok(),
            "refused though every witness fits"
        );
    }

    /// The size the rule computes is the size of a real witness, signed by the keys of the
    /// largest public key and signature, encoded as a state transition encodes it.
    #[test]
    fn should_compute_the_encoded_size_of_the_largest_witness_exactly() {
        const ML_DSA: KeyType = KeyType::ML_DSA_65;
        const SLH_DSA: KeyType = KeyType::SLH_DSA_SHA2_128S;
        const COMPOSITE: KeyType = KeyType::ML_DSA_65_ECDSA_P384;
        let (_, max_keys) = latest_limits();
        let many: Vec<(KeyType, u8)> = (1..=max_keys).map(|seed| (ML_DSA, seed)).collect();
        /// A threshold, the keys of a set by type and seed, and the positions of the keys
        /// that sign its largest witness.
        type Case = (u8, Vec<(KeyType, u8)>, Vec<usize>);
        let cases: Vec<Case> = vec![
            (1, vec![(ML_DSA, 1)], vec![0]),
            (2, vec![(ML_DSA, 1), (ML_DSA, 2), (ML_DSA, 3)], vec![0, 1]),
            (1, vec![(ML_DSA, 1), (SLH_DSA, 2)], vec![1]),
            // Two keys of each scheme, three signing: both SLH-DSA keys and an ML-DSA key.
            (
                3,
                vec![(ML_DSA, 1), (SLH_DSA, 2), (ML_DSA, 3), (SLH_DSA, 4)],
                vec![0, 1, 3],
            ),
            (1, vec![(COMPOSITE, 1)], vec![0]),
            // A key of each scheme, two signing: the SLH-DSA key and the composite key, whose
            // key and signature are larger than those of the ML-DSA key.
            (
                2,
                vec![(ML_DSA, 1), (COMPOSITE, 2), (SLH_DSA, 3)],
                vec![1, 2],
            ),
            (1, many, vec![usize::from(max_keys) - 1]),
        ];
        for (threshold, keys, signers) in cases {
            let seeds: Vec<Vec<u8>> = keys
                .iter()
                .map(|(key_type, seed)| private_key(*key_type, *seed))
                .collect();
            let public_keys: Vec<Vec<u8>> = keys
                .iter()
                .zip(&seeds)
                .map(|((key_type, _), seed)| {
                    AddressKeySet::public_key_from_private_key(*key_type, seed)
                        .expect("expected a public key")
                })
                .collect();
            let signing_keys: Vec<(KeyType, P2pqshSigningKey)> = keys
                .iter()
                .enumerate()
                .map(|(index, (key_type, _))| {
                    let signing_key = if signers.contains(&index) {
                        P2pqshSigningKey::PrivateKey(&seeds[index])
                    } else {
                        P2pqshSigningKey::PublicKey(&public_keys[index])
                    };
                    (*key_type, signing_key)
                })
                .collect();
            let witness = AddressWitness::p2pqsh_from_keys(threshold, &signing_keys, b"signable")
                .expect("expected a witness");
            let encoded_size = bincode::encode_to_vec(&witness, PLATFORM_BINCODE_CONFIG)
                .expect("expected to encode the witness")
                .len();
            let set_keys: Vec<AddressKeySetKey> = keys
                .iter()
                .map(|(key_type, seed)| key(*key_type, *seed))
                .collect();
            assert_eq!(
                AddressKeySet::largest_witness_size(threshold, &set_keys).expect("expected a size"),
                encoded_size,
                "{threshold} of {keys:?}"
            );
            assert!(set(threshold, set_keys).is_ok());
        }
        // The formula, for one key of each scheme that signs alone.
        assert_eq!(
            AddressKeySet::largest_witness_size(1, &[hashed(ML_DSA, 1)]).unwrap(),
            2 + 1 + (2 + 3 + 1952 + 3 + 3309)
        );
        assert_eq!(
            AddressKeySet::largest_witness_size(1, &[hashed(SLH_DSA, 1)]).unwrap(),
            2 + 1 + (2 + 1 + 32 + 3 + 7856)
        );
        assert_eq!(
            AddressKeySet::largest_witness_size(1, &[hashed(COMPOSITE, 1)]).unwrap(),
            2 + 1 + (2 + 3 + 2001 + 3 + 3405)
        );
        // Signed by its two ML-DSA keys and one SLH-DSA key, the set of two keys of each
        // scheme with a threshold of three has a smaller witness than its largest.
        let two_of_each = [
            hashed(ML_DSA, 1),
            hashed(SLH_DSA, 2),
            hashed(ML_DSA, 3),
            hashed(SLH_DSA, 4),
        ];
        assert!(
            encoded_witness_size(3, &[ML_DSA, ML_DSA, SLH_DSA], &[SLH_DSA])
                < AddressKeySet::largest_witness_size(3, &two_of_each).unwrap()
        );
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
            KeyType::ML_DSA_65_ECDSA_P384,
        ] {
            let private_key = private_key(key_type, 7);
            let public_key = AddressKeySet::public_key_from_private_key(key_type, &private_key)
                .expect("expected a public key");
            assert_eq!(key(key_type, 7).key_type, key_type);
            let signature = AddressKeySet::sign(key_type, &private_key, &ADDRESS_HASH, b"message")
                .expect("expected to sign");
            assert!(
                AddressKeySet::verify_signature(
                    key_type,
                    &public_key,
                    &ADDRESS_HASH,
                    b"message",
                    &signature
                )
                .is_ok(),
                "{key_type}"
            );
            assert!(AddressKeySet::verify_signature(
                key_type,
                &public_key,
                &ADDRESS_HASH,
                b"another message",
                &signature
            )
            .is_err());
            let other_key = AddressKeySet::public_key_from_private_key(
                key_type,
                &self::private_key(key_type, 8),
            )
            .expect("expected a public key");
            assert!(AddressKeySet::verify_signature(
                key_type,
                &other_key,
                &ADDRESS_HASH,
                b"message",
                &signature
            )
            .is_err());
            // Nor for another set holding the key.
            assert!(
                AddressKeySet::verify_signature(
                    key_type,
                    &public_key,
                    &[4; 32],
                    b"message",
                    &signature
                )
                .is_err(),
                "{key_type}"
            );
        }
    }

    /// The context string is consensus: the bytes of [`P2PQSH_SIGNING_CONTEXT`] followed by
    /// the hash of the address, 57 bytes, as a signature made with the scheme directly shows.
    #[test]
    fn should_sign_under_the_set_signing_context_followed_by_the_address_hash() {
        let context = signing_context(&ADDRESS_HASH);
        let mut expected = b"DASH_PLATFORM_ADDRESS_SET".to_vec();
        expected.extend_from_slice(&ADDRESS_HASH);
        assert_eq!(context, expected);
        assert_eq!(context.len(), 57);

        let public_key = ml_dsa_65::public_key_from_seed(&SEED);
        let with_the_scheme =
            ml_dsa_65::sign_with_context(b"message", &SEED, &expected).expect("expected to sign");
        assert_eq!(
            AddressKeySet::sign(KeyType::ML_DSA_65, &SEED, &ADDRESS_HASH, b"message")
                .expect("expected to sign"),
            with_the_scheme
        );
        assert!(AddressKeySet::verify_signature(
            KeyType::ML_DSA_65,
            &public_key,
            &ADDRESS_HASH,
            b"message",
            &with_the_scheme
        )
        .is_ok());
        // Not a signature under the start of the context without the hash of the set.
        let without_the_set =
            ml_dsa_65::sign_with_context(b"message", &SEED, P2PQSH_SIGNING_CONTEXT)
                .expect("expected to sign");
        assert!(AddressKeySet::verify_signature(
            KeyType::ML_DSA_65,
            &public_key,
            &ADDRESS_HASH,
            b"message",
            &without_the_set
        )
        .is_err());
    }

    /// Two sets that hold the same key: a signature the key makes for one is not a signature
    /// for the other, so with both sets inputs of one transition, one signature does not count
    /// for both.
    #[test]
    fn should_not_take_a_signature_made_for_another_set_holding_the_key() {
        let shared = key(KeyType::ML_DSA_65, 7);
        let first = set(1, vec![shared, key(KeyType::ML_DSA_65, 1)]).expect("expected a set");
        let second = set(1, vec![shared, key(KeyType::ML_DSA_65, 2)]).expect("expected a set");
        let public_key = AddressKeySet::public_key_from_private_key(KeyType::ML_DSA_65, &SEED)
            .expect("expected a public key");
        let for_the_first =
            AddressKeySet::sign(KeyType::ML_DSA_65, &SEED, &first.hash(), b"message")
                .expect("expected to sign");
        let for_the_second =
            AddressKeySet::sign(KeyType::ML_DSA_65, &SEED, &second.hash(), b"message")
                .expect("expected to sign");
        assert_ne!(for_the_first, for_the_second);
        for (key_set, own, other) in [
            (&first, &for_the_first, &for_the_second),
            (&second, &for_the_second, &for_the_first),
        ] {
            assert!(AddressKeySet::verify_signature(
                KeyType::ML_DSA_65,
                &public_key,
                &key_set.hash(),
                b"message",
                own
            )
            .is_ok());
            assert!(AddressKeySet::verify_signature(
                KeyType::ML_DSA_65,
                &public_key,
                &key_set.hash(),
                b"message",
                other
            )
            .is_err());
        }
    }

    /// A signature made for a set is not a witness of the P2PQKH address of the same key,
    /// and a witness of that address is not a signature for a set.
    #[test]
    fn should_not_take_a_p2pqkh_witness_for_a_set_signature_or_the_reverse() {
        let public_key = AddressPublicKey::from_private_key(KeyType::ML_DSA_65, &SEED)
            .expect("expected a public key");
        let for_the_set = AddressKeySet::sign(KeyType::ML_DSA_65, &SEED, &ADDRESS_HASH, b"message")
            .expect("expected to sign");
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
                &ADDRESS_HASH,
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
            &ADDRESS_HASH,
            b"message",
            &identity_signature
        )
        .is_err());
    }

    /// The same for a composite key: the context string that names the set is inside the
    /// message both of its halves sign, so its signature for a set is not a witness of its own
    /// `P2pqkh` address, not a signature for another set, and not the signature of an identity
    /// key, and none of those is a signature for the set. Nor does a set take a signature one
    /// half of which was made for it and the other for something else.
    #[test]
    fn should_bind_both_halves_of_a_composite_signature_to_the_set() {
        const COMPOSITE: KeyType = KeyType::ML_DSA_65_ECDSA_P384;
        let private_key = private_key(COMPOSITE, 7);
        let public_key = AddressPublicKey::from_private_key(COMPOSITE, &private_key)
            .expect("expected a public key");
        let verifies_for_the_set = |signature: &[u8]| {
            AddressKeySet::verify_signature(
                COMPOSITE,
                public_key.data().as_slice(),
                &ADDRESS_HASH,
                b"message",
                signature,
            )
            .is_ok()
        };
        let for_the_set = AddressKeySet::sign(COMPOSITE, &private_key, &ADDRESS_HASH, b"message")
            .expect("expected to sign");
        assert_eq!(for_the_set.len(), ml_dsa_65_ecdsa_p384::SIGNATURE_SIZE);
        assert!(verifies_for_the_set(&for_the_set));

        let for_another_set = AddressKeySet::sign(COMPOSITE, &private_key, &[4; 32], b"message")
            .expect("expected to sign");
        let for_the_address = AddressPublicKey::sign_witness(
            COMPOSITE,
            &private_key,
            P2pqkhWitnessForm::CarriesPublicKey,
            b"message",
        )
        .expect("expected to sign");
        let identity_signature = ml_dsa_65_ecdsa_p384::sign(
            b"message",
            ml_dsa_65_ecdsa_p384::private_key_from_slice(&private_key).expect("expected 80 bytes"),
        )
        .expect("expected to sign");
        for (other, name) in [
            (&for_another_set, "a signature for another set"),
            (&for_the_address, "a witness of the key's own address"),
            (&identity_signature, "an identity key's signature"),
        ] {
            assert!(!verifies_for_the_set(other), "{name}");
            // Each half of it in place of the set's.
            let mut with_its_ml_dsa_65_half = for_the_set.clone();
            with_its_ml_dsa_65_half[..ml_dsa_65::SIGNATURE_SIZE]
                .copy_from_slice(&other[..ml_dsa_65::SIGNATURE_SIZE]);
            assert!(
                !verifies_for_the_set(&with_its_ml_dsa_65_half),
                "the ML-DSA-65 half of {name}"
            );
            let mut with_its_p384_half = for_the_set.clone();
            with_its_p384_half[ml_dsa_65::SIGNATURE_SIZE..]
                .copy_from_slice(&other[ml_dsa_65::SIGNATURE_SIZE..]);
            assert!(
                !verifies_for_the_set(&with_its_p384_half),
                "the P-384 half of {name}"
            );
        }
        assert!(public_key
            .verify_witness_signature(
                P2pqkhWitnessForm::CarriesPublicKey,
                b"message",
                &for_the_set
            )
            .is_err());
        assert!(ml_dsa_65_ecdsa_p384::verify_data_signature(
            b"message",
            &for_the_set,
            public_key.data().as_slice()
        )
        .is_err());

        // A private key of the size of the other key types is refused for it.
        assert!(matches!(
            AddressKeySet::sign(COMPOSITE, &SEED, &ADDRESS_HASH, b"message"),
            Err(ProtocolError::PrivateKeyWrongSizeError {
                expected: 80,
                got: 32
            })
        ));
        assert!(matches!(
            AddressKeySet::public_key_from_private_key(COMPOSITE, &SEED),
            Err(ProtocolError::PrivateKeyWrongSizeError {
                expected: 80,
                got: 32
            })
        ));
    }
}
