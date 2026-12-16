use crate::address_funds::address_public_key::scheme_sizes;
use crate::address_funds::{AddressKeySet, AddressPublicKey, P2PQSH_HASH_SIZE};
use crate::identity::KeyType;
use std::collections::BTreeMap;

/// Operations performed during address witness verification.
///
/// This struct tracks the cryptographic operations performed when verifying
/// address witnesses (P2PKH, P2SH and P2PQKH), which are used to calculate processing fees.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddressWitnessVerificationOperations {
    /// Number of ECDSA secp256k1 signature verifications performed.
    /// Each verification involves elliptic curve operations.
    pub ecdsa_signature_verifications: u16,

    /// Number of times we hash the signable bytes using sha256d.
    /// For P2PKH: 1 (hash computed once for signature verification)
    /// For P2SH multisig: 1 (hash computed once, reused for all signatures)
    ///
    /// Note: This is NOT per signature - with P2SH optimization, the message
    /// hash is computed once and reused for all signature verifications.
    pub message_hash_count: u16,

    /// Number of public key hash (Hash160) verifications performed.
    /// Hash160 = RIPEMD160(SHA256(pubkey))
    pub pubkey_hash_verifications: u16,

    /// Number of script hash (SHA256) verifications performed.
    /// Used to verify P2SH redeem scripts.
    pub script_hash_verifications: u16,

    /// Size of the signable bytes in bytes.
    /// Used to calculate the number of SHA256 blocks for the first SHA256.
    /// The second SHA256 (finalization) is always 1 block (32-byte input).
    pub signable_bytes_len: usize,

    /// Number of signature verifications performed for the witnesses that name the type of
    /// the key that signed, by that key type: the witnesses of post-quantum addresses. The
    /// post-quantum schemes take the signable bytes as they are, so no hash of the message
    /// is counted for them.
    pub keyed_signature_verifications: BTreeMap<KeyType, u16>,

    /// Number of SHA-256 blocks hashed to check the public keys witnesses carry against
    /// their addresses. A witness that uses the stored public key hashes none: Drive stores
    /// a key only under the address it hashes to, so the stored key is not hashed again.
    ///
    /// The blocks of every such hash of a transition are charged as one hash operation, as
    /// the public key hashes and the message hashes of the earlier address types are.
    pub public_key_hash_blocks: u16,
}

/// The number of blocks SHA-256 processes for a message of `len` bytes: the message, one
/// byte of padding and the eight bytes of its length, in blocks of 64 bytes.
pub(crate) fn sha256_blocks(len: usize) -> u16 {
    u16::try_from((len + 9).div_ceil(64)).unwrap_or(u16::MAX)
}

impl AddressWitnessVerificationOperations {
    /// Create a new empty operations tracker
    pub fn new() -> Self {
        Self::default()
    }

    /// Counts one signature of a key of a `P2pqsh` set, by its key type. The keys of a set
    /// sign the signable bytes as they are, so no hash of the message is counted.
    pub(crate) fn count_key_set_signature(&mut self, key_type: KeyType) {
        let count = self
            .keyed_signature_verifications
            .entry(key_type)
            .or_default();
        *count = count.saturating_add(1);
    }

    /// Operations for a single P2PKH witness verification
    ///
    /// # Arguments
    /// * `signable_bytes_len` - Length of the signable bytes being signed
    pub fn for_p2pkh(signable_bytes_len: usize) -> Self {
        Self {
            ecdsa_signature_verifications: 1,
            message_hash_count: 1,
            pubkey_hash_verifications: 1,
            script_hash_verifications: 0,
            signable_bytes_len,
            ..Default::default()
        }
    }

    /// Operations for a P2SH multisig witness verification
    ///
    /// # Arguments
    /// * `signatures_verified` - Number of signatures that were actually verified
    ///   (may be more than threshold due to signature ordering in CHECKMULTISIG)
    /// * `signable_bytes_len` - Length of the signable bytes being signed
    pub fn for_p2sh_multisig(signatures_verified: u16, signable_bytes_len: usize) -> Self {
        Self {
            ecdsa_signature_verifications: signatures_verified,
            // Hash is computed once and reused for all signature verifications
            message_hash_count: 1,
            pubkey_hash_verifications: 0,
            script_hash_verifications: 1,
            signable_bytes_len,
            ..Default::default()
        }
    }

    /// Operations for a P2PQKH witness that carries `public_key`: the key is hashed to the
    /// address and one signature is verified with it.
    pub fn for_p2pqkh(public_key: &AddressPublicKey) -> Self {
        Self {
            keyed_signature_verifications: [(public_key.key_type(), 1)].into(),
            public_key_hash_blocks: public_key.hash_blocks(),
            ..Default::default()
        }
    }

    /// Operations for a P2PQKH witness verified with the stored `public_key`: one signature
    /// verification. Reading the stored key is the reader's operation, not counted here.
    pub fn for_p2pqkh_stored_key(public_key: &AddressPublicKey) -> Self {
        Self {
            keyed_signature_verifications: [(public_key.key_type(), 1)].into(),
            ..Default::default()
        }
    }

    /// Operations for a P2PQKH witness of `key_type` that carries its public key, counted from
    /// the key type alone: what [`Self::for_p2pqkh`] counts for a key of that type, whose size
    /// the type fixes. For a caller that charges a witness it does not read. `None` for a key
    /// type an address may not use, for which no witness verifies.
    pub fn for_p2pqkh_of_key_type(key_type: KeyType) -> Option<Self> {
        let (public_key_size, _) = scheme_sizes(key_type)?;
        Some(Self {
            keyed_signature_verifications: [(key_type, 1)].into(),
            // The key type and the key, as `AddressPublicKey::hash_blocks` hashes them
            public_key_hash_blocks: sha256_blocks(1 + public_key_size),
            ..Default::default()
        })
    }

    /// Operations for a P2PQKH witness verified with the stored public key of `key_type`,
    /// counted from the key type alone: what [`Self::for_p2pqkh_stored_key`] counts for a
    /// stored key of that type.
    pub fn for_p2pqkh_stored_key_of_key_type(key_type: KeyType) -> Self {
        Self {
            keyed_signature_verifications: [(key_type, 1)].into(),
            ..Default::default()
        }
    }

    /// Operations for a P2PQSH witness whose set holds `keys`, each by its key type and
    /// whether it signs, in the order of the set: the public key hash of each key that signs,
    /// the hash of the set, and one signature verification for each key that signs. What the
    /// verification of a witness of such a set counts, from the key types alone. `None` when a
    /// key that signs is of a type a set may not hold, for which no witness verifies.
    pub fn for_p2pqsh_of_keys(keys: &[(KeyType, bool)]) -> Option<Self> {
        let mut operations = Self::default();
        let mut public_key_hash_blocks = 0u16;
        for (key_type, signs) in keys {
            if !signs {
                continue;
            }
            let (public_key_size, _) = scheme_sizes(*key_type)?;
            public_key_hash_blocks = public_key_hash_blocks.saturating_add(sha256_blocks(
                AddressKeySet::key_hashed_size(public_key_size),
            ));
            operations.count_key_set_signature(*key_type);
        }
        // The threshold and the number of keys, then the key type and the key hash of each
        // key, as `AddressKeySet::hashed_size` hashes them
        let set_hashed_size = 2 + keys.len().saturating_mul(1 + P2PQSH_HASH_SIZE);
        operations.public_key_hash_blocks =
            public_key_hash_blocks.saturating_add(sha256_blocks(set_hashed_size));
        Some(operations)
    }

    /// Counts the same operations as [`Self::for_p2pqsh_of_keys`] from the key types and
    /// signer counts of a declaration. Only signing types need a supported scheme.
    pub fn for_p2pqsh_of_counts(
        key_types: &[KeyType],
        signer_counts: &BTreeMap<KeyType, u8>,
    ) -> Option<Self> {
        let mut operations = Self::default();
        let set_hashed_size = 2 + key_types.len().saturating_mul(1 + P2PQSH_HASH_SIZE);
        operations.public_key_hash_blocks = sha256_blocks(set_hashed_size);
        for (&key_type, &count) in signer_counts {
            if count == 0 {
                continue;
            }
            let (public_key_size, _) = scheme_sizes(key_type)?;
            let blocks = sha256_blocks(AddressKeySet::key_hashed_size(public_key_size));
            for _ in 0..count {
                operations.public_key_hash_blocks =
                    operations.public_key_hash_blocks.saturating_add(blocks);
                operations.count_key_set_signature(key_type);
            }
        }
        Some(operations)
    }

    /// Combine operations from multiple witness verifications
    pub fn combine(&mut self, other: &Self) {
        self.ecdsa_signature_verifications = self
            .ecdsa_signature_verifications
            .saturating_add(other.ecdsa_signature_verifications);
        self.message_hash_count = self
            .message_hash_count
            .saturating_add(other.message_hash_count);
        self.pubkey_hash_verifications = self
            .pubkey_hash_verifications
            .saturating_add(other.pubkey_hash_verifications);
        self.script_hash_verifications = self
            .script_hash_verifications
            .saturating_add(other.script_hash_verifications);
        // Use the max signable_bytes_len since all signatures sign the same bytes
        self.signable_bytes_len = self.signable_bytes_len.max(other.signable_bytes_len);
        for (key_type, count) in &other.keyed_signature_verifications {
            let total = self
                .keyed_signature_verifications
                .entry(*key_type)
                .or_default();
            *total = total.saturating_add(*count);
        }
        self.public_key_hash_blocks = self
            .public_key_hash_blocks
            .saturating_add(other.public_key_hash_blocks);
    }

    /// Total number of signature verifications
    pub fn total_signature_verifications(&self) -> u16 {
        self.keyed_signature_verifications
            .values()
            .fold(self.ecdsa_signature_verifications, |total, count| {
                total.saturating_add(*count)
            })
    }

    /// Total number of hash operations
    pub fn total_hash_operations(&self) -> u16 {
        self.pubkey_hash_verifications
            .saturating_add(self.script_hash_verifications)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address_funds::{AddressKeySetKey, AddressWitness, P2pqshSigningKey};
    use platform_version::version::PlatformVersion;

    #[test]
    fn should_count_p2pqsh_operations_identically_for_signer_counts_and_positions() {
        let ml = KeyType::ML_DSA_65;
        let composite = KeyType::ML_DSA_65_ECDSA_P384;
        let slh = KeyType::SLH_DSA_SHA2_128S;
        let unsupported = KeyType::ECDSA_SECP256K1;
        for types in [
            vec![ml],
            vec![ml, ml, composite, slh, composite],
            vec![unsupported, ml],
        ] {
            for mask in 0..(1 << types.len()) {
                let mut counts = BTreeMap::new();
                let mut keys = Vec::new();
                for (index, &ty) in types.iter().enumerate() {
                    let signs = mask & (1 << index) != 0;
                    *counts.entry(ty).or_default() += u8::from(signs);
                    keys.push((ty, signs));
                }
                let by_count =
                    AddressWitnessVerificationOperations::for_p2pqsh_of_counts(&types, &counts);
                assert_eq!(by_count.is_none(), keys.contains(&(unsupported, true)));
                assert_eq!(
                    by_count,
                    AddressWitnessVerificationOperations::for_p2pqsh_of_keys(&keys),
                    "{keys:?}"
                );
            }
        }

        let max_keys = PlatformVersion::latest()
            .system_limits
            .max_p2pqsh_keys
            .unwrap();
        let types = vec![ml; usize::from(max_keys)];
        for count in 0..=max_keys {
            let keys: Vec<_> = (0..max_keys).map(|i| (ml, i < count)).collect();
            assert_eq!(
                AddressWitnessVerificationOperations::for_p2pqsh_of_counts(
                    &types,
                    &[(ml, count)].into()
                ),
                AddressWitnessVerificationOperations::for_p2pqsh_of_keys(&keys)
            );
        }
    }

    #[test]
    fn test_p2pkh_operations() {
        let ops = AddressWitnessVerificationOperations::for_p2pkh(100);
        assert_eq!(ops.ecdsa_signature_verifications, 1);
        assert_eq!(ops.pubkey_hash_verifications, 1);
        assert_eq!(ops.script_hash_verifications, 0);
        assert_eq!(ops.signable_bytes_len, 100);
    }

    #[test]
    fn test_p2sh_multisig_operations() {
        // 2-of-3 multisig where 2 signatures were verified
        let ops = AddressWitnessVerificationOperations::for_p2sh_multisig(2, 150);
        assert_eq!(ops.ecdsa_signature_verifications, 2);
        assert_eq!(ops.pubkey_hash_verifications, 0);
        assert_eq!(ops.script_hash_verifications, 1);
        assert_eq!(ops.signable_bytes_len, 150);
    }

    #[test]
    fn test_combine_operations() {
        let mut ops1 = AddressWitnessVerificationOperations::for_p2pkh(100);
        let ops2 = AddressWitnessVerificationOperations::for_p2sh_multisig(3, 150);

        ops1.combine(&ops2);

        assert_eq!(ops1.ecdsa_signature_verifications, 4); // 1 + 3
        assert_eq!(ops1.pubkey_hash_verifications, 1); // 1 + 0
        assert_eq!(ops1.script_hash_verifications, 1); // 0 + 1
        assert_eq!(ops1.signable_bytes_len, 150); // max(100, 150)
    }

    #[test]
    fn should_count_the_blocks_of_a_carried_p2pqkh_key_and_none_for_a_stored_one() {
        let ml_dsa_65 =
            AddressPublicKey::new(KeyType::ML_DSA_65, vec![1; 1952]).expect("expected a key");
        let slh_dsa =
            AddressPublicKey::new(KeyType::SLH_DSA_SHA2_128S, vec![1; 32]).expect("expected a key");

        let carried = AddressWitnessVerificationOperations::for_p2pqkh(&ml_dsa_65);
        // 1 byte of key type and 1,952 of key, with 9 of padding: 31 blocks. The block of the
        // tag is a constant and is not hashed again.
        assert_eq!(carried.public_key_hash_blocks, 31);
        assert_eq!(
            carried.keyed_signature_verifications,
            [(KeyType::ML_DSA_65, 1)].into()
        );
        assert_eq!(carried.ecdsa_signature_verifications, 0);
        assert_eq!(carried.message_hash_count, 0);
        // 1 + 32 + 9 = 42 bytes: one block.
        assert_eq!(
            AddressWitnessVerificationOperations::for_p2pqkh(&slh_dsa).public_key_hash_blocks,
            1
        );

        // A composite key is 49 bytes longer: 1 + 2,001 + 9 = 2,011 bytes, 32 blocks, and
        // its one signature is counted under its own key type.
        let composite = AddressPublicKey::from_private_key(KeyType::ML_DSA_65_ECDSA_P384, &[7; 80])
            .expect("expected a key");
        let carried_composite = AddressWitnessVerificationOperations::for_p2pqkh(&composite);
        assert_eq!(carried_composite.public_key_hash_blocks, 32);
        assert_eq!(
            carried_composite.keyed_signature_verifications,
            [(KeyType::ML_DSA_65_ECDSA_P384, 1)].into()
        );
        assert_eq!(
            AddressWitnessVerificationOperations::for_p2pqkh_stored_key(&composite)
                .public_key_hash_blocks,
            0
        );

        let stored = AddressWitnessVerificationOperations::for_p2pqkh_stored_key(&ml_dsa_65);
        assert_eq!(stored.public_key_hash_blocks, 0);
        assert_eq!(
            stored.keyed_signature_verifications,
            [(KeyType::ML_DSA_65, 1)].into()
        );

        let mut total = AddressWitnessVerificationOperations::for_p2pkh(100);
        total.combine(&carried);
        total.combine(&stored);
        total.combine(&AddressWitnessVerificationOperations::for_p2pqkh(&slh_dsa));
        assert_eq!(
            total.keyed_signature_verifications,
            [(KeyType::ML_DSA_65, 2), (KeyType::SLH_DSA_SHA2_128S, 1)].into()
        );
        assert_eq!(total.public_key_hash_blocks, 32);
        assert_eq!(total.total_signature_verifications(), 4);
    }

    /// The counts from a key type alone are the counts of verifying a witness of that key
    /// type, for every key type an address may use and, for a key set, whichever of its keys
    /// sign: a caller that charges a witness it does not read charges what verifying it costs.
    #[test]
    fn should_count_from_the_key_types_what_the_verification_of_the_witness_counts() {
        let platform_version = PlatformVersion::latest();
        let private_key = |key_type: KeyType, seed: u8| {
            let size = if key_type == KeyType::ML_DSA_65_ECDSA_P384 {
                80
            } else {
                32
            };
            vec![seed; size]
        };
        let key_types = [
            KeyType::ML_DSA_65,
            KeyType::SLH_DSA_SHA2_128S,
            KeyType::ML_DSA_65_ECDSA_P384,
        ];
        for key_type in key_types {
            let public_key =
                AddressPublicKey::from_private_key(key_type, &private_key(key_type, 3))
                    .expect("expected a key");
            assert_eq!(
                AddressWitnessVerificationOperations::for_p2pqkh_of_key_type(key_type),
                Some(AddressWitnessVerificationOperations::for_p2pqkh(
                    &public_key
                ))
            );
            assert_eq!(
                AddressWitnessVerificationOperations::for_p2pqkh_stored_key_of_key_type(key_type),
                AddressWitnessVerificationOperations::for_p2pqkh_stored_key(&public_key)
            );
        }
        for key_type in [KeyType::ECDSA_SECP256K1, KeyType::ML_DSA_65_HASH256] {
            assert_eq!(
                AddressWitnessVerificationOperations::for_p2pqkh_of_key_type(key_type),
                None
            );
            assert_eq!(
                AddressWitnessVerificationOperations::for_p2pqsh_of_keys(&[(key_type, true)]),
                None
            );
        }

        // Two of a set of one key of each type, signed by each pair in turn
        let signable_bytes = b"signable";
        let private_keys: Vec<Vec<u8>> = key_types
            .iter()
            .enumerate()
            .map(|(seed, key_type)| private_key(*key_type, seed as u8 + 10))
            .collect();
        let public_keys: Vec<Vec<u8>> = key_types
            .iter()
            .zip(&private_keys)
            .map(|(key_type, private_key)| {
                AddressKeySet::public_key_from_private_key(*key_type, private_key)
                    .expect("expected a key")
            })
            .collect();
        let set_keys: Vec<AddressKeySetKey> = key_types
            .iter()
            .zip(&public_keys)
            .map(|(key_type, public_key)| AddressKeySetKey {
                key_type: *key_type,
                key_hash: AddressKeySet::key_hash(*key_type, public_key).expect("expected a hash"),
            })
            .collect();
        let address = AddressKeySet::new(2, set_keys, platform_version)
            .expect("expected a set")
            .address();
        for signers in [
            [true, true, false],
            [true, false, true],
            [false, true, true],
        ] {
            let keys: Vec<(KeyType, P2pqshSigningKey)> = key_types
                .iter()
                .enumerate()
                .map(|(index, key_type)| {
                    let key = if signers[index] {
                        P2pqshSigningKey::PrivateKey(&private_keys[index])
                    } else {
                        P2pqshSigningKey::PublicKey(&public_keys[index])
                    };
                    (*key_type, key)
                })
                .collect();
            let witness = AddressWitness::p2pqsh_from_keys(2, &keys, signable_bytes)
                .expect("expected a witness");
            let verified = address
                .verify_bytes_against_witness(&witness, None, signable_bytes, platform_version)
                .expect("expected the witness to verify");
            let declared: Vec<(KeyType, bool)> = key_types
                .iter()
                .zip(signers)
                .map(|(key_type, signs)| (*key_type, signs))
                .collect();
            assert_eq!(
                AddressWitnessVerificationOperations::for_p2pqsh_of_keys(&declared),
                Some(verified),
                "{signers:?}"
            );
        }
    }
}
