//! The signer a persisted [`Strategy`](crate::Strategy) carries, in a format an older binary
//! reads in full or refuses, and never reads in part.
//!
//! Strategies are persisted (Dash Evo Tool saves them) with the signer as the last field. That
//! field was an `Option<SimpleSigner>`, when `SimpleSigner` had four maps of keys. It has since
//! gained two maps, of the keys of `P2pqkh` addresses, then a map of the private keys that are
//! not 32 bytes (those of `ECDSA_P384` keys), and then a map of the keys of `P2pqkh` addresses
//! whose private key is not 32 bytes (`ML_DSA_65_ECDSA_P384` keys). Encoded as
//! `Option<SimpleSigner>` still, a
//! strategy holding such keys would be read by an older binary as the four maps it knows (a
//! decode ignores the bytes after the value), losing the other keys when it saved the strategy
//! again, and a strategy an older binary saved would not decode here.
//!
//! The field is therefore a [`PersistedSigner`], whose variant indexes line up with the tags of
//! that `Option`: under `PLATFORM_BINCODE_CONFIG` an `Option` tag is one byte, 0 or 1, and an
//! enum variant index is a varint `u32`, one byte of the same value below 251.

use bincode::{Decode, Encode};
use dpp::address_funds::P2PQKH_HASH_SIZE;
use dpp::identity::{IdentityPublicKey, KeyType};
use simple_signer::signer::SimpleSigner;
use std::collections::BTreeMap;

/// `SimpleSigner`'s fields before it held the keys of `P2pqkh` addresses, in their order, so
/// that [`PersistedSigner::V0`] has the bytes of `Some` of that signer. It never gains a field:
/// an older binary reads these four maps and nothing more.
#[derive(Clone, Encode, Decode)]
pub(crate) struct SimpleSignerV0 {
    private_keys: BTreeMap<IdentityPublicKey, [u8; 32]>,
    private_keys_in_creation: BTreeMap<IdentityPublicKey, [u8; 32]>,
    address_private_keys: BTreeMap<[u8; 20], [u8; 32]>,
    address_private_keys_in_creation: BTreeMap<[u8; 20], [u8; 32]>,
}

/// `SimpleSigner`'s fields before it held private keys of other sizes than 32 bytes, in their
/// order, so that [`PersistedSigner::V1`] keeps the bytes it was given when it was the latest
/// layout. It never gains a field: a binary of that time reads these six maps and nothing more.
#[derive(Clone, Encode, Decode)]
pub(crate) struct SimpleSignerV1 {
    private_keys: BTreeMap<IdentityPublicKey, [u8; 32]>,
    private_keys_in_creation: BTreeMap<IdentityPublicKey, [u8; 32]>,
    address_private_keys: BTreeMap<[u8; 20], [u8; 32]>,
    address_private_keys_in_creation: BTreeMap<[u8; 20], [u8; 32]>,
    p2pqkh_address_private_keys: BTreeMap<[u8; P2PQKH_HASH_SIZE], (KeyType, [u8; 32])>,
    p2pqkh_address_private_keys_in_creation: BTreeMap<[u8; P2PQKH_HASH_SIZE], (KeyType, [u8; 32])>,
}

/// `SimpleSigner`'s fields before it held the keys of `P2pqkh` addresses whose private key is
/// not 32 bytes, in their order, so that [`PersistedSigner::V2`] keeps the bytes it was given
/// when it was the latest layout. It never gains a field: a binary of that time reads these
/// seven maps and nothing more.
#[derive(Clone, Encode, Decode)]
pub(crate) struct SimpleSignerV2 {
    private_keys: BTreeMap<IdentityPublicKey, [u8; 32]>,
    private_keys_in_creation: BTreeMap<IdentityPublicKey, [u8; 32]>,
    address_private_keys: BTreeMap<[u8; 20], [u8; 32]>,
    address_private_keys_in_creation: BTreeMap<[u8; 20], [u8; 32]>,
    p2pqkh_address_private_keys: BTreeMap<[u8; P2PQKH_HASH_SIZE], (KeyType, [u8; 32])>,
    p2pqkh_address_private_keys_in_creation: BTreeMap<[u8; P2PQKH_HASH_SIZE], (KeyType, [u8; 32])>,
    private_keys_of_other_sizes: BTreeMap<IdentityPublicKey, Vec<u8>>,
}

/// The signer of a persisted strategy. What is persisted is a variant's position, so the
/// variants keep their order.
#[derive(Clone, Encode, Decode)]
pub(crate) enum PersistedSigner {
    /// No signer: index 0, the bytes of `Option::None`.
    None,
    /// A signer holding no key of a `P2pqkh` address: index 1 and the four maps, the bytes of
    /// `Option::Some` of `SimpleSigner` as it was, which an older binary reads in full.
    V0(SimpleSignerV0),
    /// A signer holding a key of a `P2pqkh` address and no private key of another size than 32
    /// bytes: index 2 and the six maps. An older binary refuses index 2, which is no tag of its
    /// `Option`, rather than read the four maps and drop the rest.
    V1(SimpleSignerV1),
    /// A signer holding a private key of another size than 32 bytes (an `ECDSA_P384` key) and
    /// no such key of a `P2pqkh` address: index 3, the six maps of [`SimpleSignerV1`] followed
    /// by `private_keys_of_other_sizes`. A binary that knows [`PersistedSigner::V1`] at most
    /// refuses index 3 rather than drop those keys.
    V2(SimpleSignerV2),
    /// A signer holding the key of a `P2pqkh` address whose private key is not 32 bytes (an
    /// `ML_DSA_65_ECDSA_P384` key): index 4 and `SimpleSigner` as it is, the seven maps of
    /// [`SimpleSignerV2`] followed by `p2pqkh_address_private_keys_of_other_sizes`. A binary
    /// that knows [`PersistedSigner::V2`] at most refuses index 4 rather than drop those keys.
    ///
    /// The bytes are `SimpleSigner`'s derived encoding, which a field added to `SimpleSigner`
    /// changes. Such a change freezes the fields of today in a struct of their own, as
    /// [`SimpleSignerV0`], [`SimpleSignerV1`] and [`SimpleSignerV2`] do, and adds a variant;
    /// the conversion from `Option<SimpleSigner>` names every field, so it does not compile
    /// until then.
    V3(SimpleSigner),
}

impl From<Option<SimpleSigner>> for PersistedSigner {
    fn from(signer: Option<SimpleSigner>) -> Self {
        let Some(SimpleSigner {
            private_keys,
            private_keys_in_creation,
            address_private_keys,
            address_private_keys_in_creation,
            p2pqkh_address_private_keys,
            p2pqkh_address_private_keys_in_creation,
            private_keys_of_other_sizes,
            p2pqkh_address_private_keys_of_other_sizes,
        }) = signer
        else {
            return PersistedSigner::None;
        };
        if !p2pqkh_address_private_keys_of_other_sizes.is_empty() {
            PersistedSigner::V3(SimpleSigner {
                private_keys,
                private_keys_in_creation,
                address_private_keys,
                address_private_keys_in_creation,
                p2pqkh_address_private_keys,
                p2pqkh_address_private_keys_in_creation,
                private_keys_of_other_sizes,
                p2pqkh_address_private_keys_of_other_sizes,
            })
        } else if !private_keys_of_other_sizes.is_empty() {
            PersistedSigner::V2(SimpleSignerV2 {
                private_keys,
                private_keys_in_creation,
                address_private_keys,
                address_private_keys_in_creation,
                p2pqkh_address_private_keys,
                p2pqkh_address_private_keys_in_creation,
                private_keys_of_other_sizes,
            })
        } else if p2pqkh_address_private_keys.is_empty()
            && p2pqkh_address_private_keys_in_creation.is_empty()
        {
            PersistedSigner::V0(SimpleSignerV0 {
                private_keys,
                private_keys_in_creation,
                address_private_keys,
                address_private_keys_in_creation,
            })
        } else {
            PersistedSigner::V1(SimpleSignerV1 {
                private_keys,
                private_keys_in_creation,
                address_private_keys,
                address_private_keys_in_creation,
                p2pqkh_address_private_keys,
                p2pqkh_address_private_keys_in_creation,
            })
        }
    }
}

impl From<PersistedSigner> for Option<SimpleSigner> {
    fn from(signer: PersistedSigner) -> Self {
        match signer {
            PersistedSigner::None => None,
            PersistedSigner::V0(SimpleSignerV0 {
                private_keys,
                private_keys_in_creation,
                address_private_keys,
                address_private_keys_in_creation,
            }) => Some(SimpleSigner {
                private_keys,
                private_keys_in_creation,
                address_private_keys,
                address_private_keys_in_creation,
                // A signer persisted in this layout holds no key of a `P2pqkh` address and no
                // private key of another size than 32 bytes.
                p2pqkh_address_private_keys: BTreeMap::new(),
                p2pqkh_address_private_keys_in_creation: BTreeMap::new(),
                private_keys_of_other_sizes: BTreeMap::new(),
                p2pqkh_address_private_keys_of_other_sizes: BTreeMap::new(),
            }),
            PersistedSigner::V1(SimpleSignerV1 {
                private_keys,
                private_keys_in_creation,
                address_private_keys,
                address_private_keys_in_creation,
                p2pqkh_address_private_keys,
                p2pqkh_address_private_keys_in_creation,
            }) => Some(SimpleSigner {
                private_keys,
                private_keys_in_creation,
                address_private_keys,
                address_private_keys_in_creation,
                p2pqkh_address_private_keys,
                p2pqkh_address_private_keys_in_creation,
                // A signer persisted in this layout holds no private key of another size than
                // 32 bytes.
                private_keys_of_other_sizes: BTreeMap::new(),
                p2pqkh_address_private_keys_of_other_sizes: BTreeMap::new(),
            }),
            PersistedSigner::V2(SimpleSignerV2 {
                private_keys,
                private_keys_in_creation,
                address_private_keys,
                address_private_keys_in_creation,
                p2pqkh_address_private_keys,
                p2pqkh_address_private_keys_in_creation,
                private_keys_of_other_sizes,
            }) => Some(SimpleSigner {
                private_keys,
                private_keys_in_creation,
                address_private_keys,
                address_private_keys_in_creation,
                p2pqkh_address_private_keys,
                p2pqkh_address_private_keys_in_creation,
                private_keys_of_other_sizes,
                // A signer persisted in this layout holds no key of a `P2pqkh` address whose
                // private key is not 32 bytes.
                p2pqkh_address_private_keys_of_other_sizes: BTreeMap::new(),
            }),
            PersistedSigner::V3(signer) => Some(signer),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::frequency::Frequency;
    use crate::{IdentityInsertInfo, StartAddresses, StartIdentities, Strategy};
    use bincode::error::DecodeError;
    use bincode::{Decode, Encode};
    use dpp::address_funds::{PlatformAddress, P2PQKH_HASH_SIZE};
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
    use dpp::platform_serialization::PLATFORM_BINCODE_CONFIG;
    use dpp::serialization::{
        PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted,
        PlatformSerializableWithPlatformVersion,
    };
    use dpp::util::ecdsa_p384;
    use dpp::version::PlatformVersion;
    use rand::rngs::StdRng;
    use rand::SeedableRng;
    use simple_signer::signer::SimpleSigner;
    use std::collections::BTreeMap;

    /// `SimpleSigner` as binaries encoded it before it held the keys of `P2pqkh` addresses,
    /// written out here rather than taken from `SimpleSignerV0`, so that these tests hold that
    /// struct to the layout older binaries have.
    #[derive(Debug, PartialEq, Encode, Decode)]
    struct SignerOfOlderBinaries {
        private_keys: BTreeMap<IdentityPublicKey, [u8; 32]>,
        private_keys_in_creation: BTreeMap<IdentityPublicKey, [u8; 32]>,
        address_private_keys: BTreeMap<[u8; 20], [u8; 32]>,
        address_private_keys_in_creation: BTreeMap<[u8; 20], [u8; 32]>,
    }

    /// `SimpleSigner` as binaries encoded it when it held the keys of `P2pqkh` addresses and no
    /// private key of another size than 32 bytes, written out here for the same reason.
    #[derive(Debug, PartialEq, Encode, Decode)]
    struct SignerOfP2pqkhBinaries {
        private_keys: BTreeMap<IdentityPublicKey, [u8; 32]>,
        private_keys_in_creation: BTreeMap<IdentityPublicKey, [u8; 32]>,
        address_private_keys: BTreeMap<[u8; 20], [u8; 32]>,
        address_private_keys_in_creation: BTreeMap<[u8; 20], [u8; 32]>,
        p2pqkh_address_private_keys: BTreeMap<[u8; P2PQKH_HASH_SIZE], (KeyType, [u8; 32])>,
        p2pqkh_address_private_keys_in_creation:
            BTreeMap<[u8; P2PQKH_HASH_SIZE], (KeyType, [u8; 32])>,
    }

    /// The persisted signer as those binaries have it: three variants.
    #[derive(Debug, PartialEq, Encode, Decode)]
    enum PersistedSignerOfP2pqkhBinaries {
        None,
        V0(SignerOfOlderBinaries),
        V1(SignerOfP2pqkhBinaries),
    }

    /// `SimpleSigner` as binaries encoded it when it held private keys of other sizes than 32
    /// bytes and no such key of a `P2pqkh` address, written out here for the same reason.
    #[derive(Debug, PartialEq, Encode, Decode)]
    struct SignerOfP384Binaries {
        private_keys: BTreeMap<IdentityPublicKey, [u8; 32]>,
        private_keys_in_creation: BTreeMap<IdentityPublicKey, [u8; 32]>,
        address_private_keys: BTreeMap<[u8; 20], [u8; 32]>,
        address_private_keys_in_creation: BTreeMap<[u8; 20], [u8; 32]>,
        p2pqkh_address_private_keys: BTreeMap<[u8; P2PQKH_HASH_SIZE], (KeyType, [u8; 32])>,
        p2pqkh_address_private_keys_in_creation:
            BTreeMap<[u8; P2PQKH_HASH_SIZE], (KeyType, [u8; 32])>,
        private_keys_of_other_sizes: BTreeMap<IdentityPublicKey, Vec<u8>>,
    }

    /// The persisted signer as those binaries have it: four variants.
    #[derive(Debug, PartialEq, Encode, Decode)]
    enum PersistedSignerOfP384Binaries {
        None,
        V0(SignerOfOlderBinaries),
        V1(SignerOfP2pqkhBinaries),
        V2(SignerOfP384Binaries),
    }

    type SerializedContractsWithUpdates = Vec<(Vec<u8>, Option<BTreeMap<u64, Vec<u8>>>)>;

    /// `StrategyInSerializationFormat` as older binaries have it, the signer an `Option`.
    #[derive(Debug, Encode, Decode)]
    struct StrategyOfOlderBinaries {
        contracts_with_updates: SerializedContractsWithUpdates,
        operations: Vec<Vec<u8>>,
        start_identities: StartIdentities,
        start_addresses: StartAddresses,
        identities_inserts: IdentityInsertInfo,
        identity_contract_nonce_gaps: Option<Frequency>,
        signer: Option<SignerOfOlderBinaries>,
    }

    /// A signer holding keys in its four classical maps and no key of a `P2pqkh` address.
    fn classical_signer(rng: &mut StdRng, platform_version: &PlatformVersion) -> SimpleSigner {
        let mut signer = SimpleSigner::default();
        let (_, keys) = Identity::random_identity_with_main_keys_with_private_key::<Vec<_>>(
            2,
            rng,
            platform_version,
        )
        .expect("expected an identity");
        signer.add_identity_public_keys(keys);
        let (key_in_creation, private_key) = IdentityPublicKey::random_key_with_known_attributes(
            7,
            rng,
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_SECP256K1,
            None,
            platform_version,
        )
        .expect("expected a key");
        signer.add_random_address_key(rng);
        signer.commit_block_keys();
        signer
            .private_keys_in_creation
            .insert(key_in_creation, private_key);
        signer.add_random_address_key(rng);
        assert!(!signer.private_keys.is_empty() && !signer.private_keys_in_creation.is_empty());
        assert!(
            !signer.address_private_keys.is_empty()
                && !signer.address_private_keys_in_creation.is_empty()
        );
        signer
    }

    /// Signers holding `P2pqkh` address keys: one only committed keys of them, one only keys
    /// still in creation.
    fn signers_with_p2pqkh_keys(
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> [SimpleSigner; 2] {
        let mut committed = classical_signer(rng, platform_version);
        committed
            .add_random_p2pqkh_address_key(rng)
            .expect("expected an address");
        // Committed as `commit_block_keys` would, the classical keys in creation left in place.
        committed.p2pqkh_address_private_keys =
            std::mem::take(&mut committed.p2pqkh_address_private_keys_in_creation);
        let mut in_creation = classical_signer(rng, platform_version);
        in_creation
            .add_random_p2pqkh_address_key(rng)
            .expect("expected an address");
        assert!(
            !committed.p2pqkh_address_private_keys.is_empty()
                && committed.p2pqkh_address_private_keys_in_creation.is_empty()
        );
        assert!(
            in_creation.p2pqkh_address_private_keys.is_empty()
                && !in_creation
                    .p2pqkh_address_private_keys_in_creation
                    .is_empty()
        );
        [committed, in_creation]
    }

    /// A signer holding keys of `P2pqkh` addresses and the private key of an `ECDSA_P384` key.
    fn signer_with_a_p384_key(
        rng: &mut StdRng,
        platform_version: &PlatformVersion,
    ) -> SimpleSigner {
        let [mut signer, _] = signers_with_p2pqkh_keys(rng, platform_version);
        let private_key = [3; ecdsa_p384::PRIVATE_KEY_SIZE];
        let key: IdentityPublicKey = IdentityPublicKeyV0 {
            id: 9,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::MEDIUM,
            contract_bounds: None,
            key_type: KeyType::ECDSA_P384,
            read_only: false,
            data: ecdsa_p384::public_key_from_private_key(&private_key)
                .expect("expected a public key")
                .into(),
            disabled_at: None,
        }
        .into();
        signer.add_identity_public_key_with_private_key_bytes(key, private_key.to_vec());
        signer
    }

    /// A strategy without contracts or operations, whose other fields are not their defaults.
    fn strategy_with(signer: Option<SimpleSigner>) -> Strategy {
        Strategy {
            start_identities: StartIdentities {
                number_of_identities: 3,
                keys_per_identity: 2,
                starting_balances: 5,
                ..Default::default()
            },
            start_addresses: StartAddresses {
                number_of_addresses: 4,
                starting_balance: 6,
                extra_addresses: BTreeMap::from([(PlatformAddress::P2pkh([9; 20]), 7)]),
            },
            identity_contract_nonce_gaps: Some(Frequency {
                times_per_block_range: 1..3,
                chance_per_block: Some(0.5),
            }),
            signer,
            ..Default::default()
        }
    }

    /// `strategy` as an older binary encodes it, with `signer` as the signer.
    fn of_older_binaries(
        strategy: &Strategy,
        signer: Option<SignerOfOlderBinaries>,
    ) -> StrategyOfOlderBinaries {
        assert!(strategy.start_contracts.is_empty() && strategy.operations.is_empty());
        StrategyOfOlderBinaries {
            contracts_with_updates: vec![],
            operations: vec![],
            start_identities: strategy.start_identities.clone(),
            start_addresses: strategy.start_addresses.clone(),
            identities_inserts: strategy.identity_inserts.clone(),
            identity_contract_nonce_gaps: strategy.identity_contract_nonce_gaps.clone(),
            signer,
        }
    }

    fn as_of_older_binaries(signer: &SimpleSigner) -> SignerOfOlderBinaries {
        SignerOfOlderBinaries {
            private_keys: signer.private_keys.clone(),
            private_keys_in_creation: signer.private_keys_in_creation.clone(),
            address_private_keys: signer.address_private_keys.clone(),
            address_private_keys_in_creation: signer.address_private_keys_in_creation.clone(),
        }
    }

    fn serialize(strategy: &Strategy, platform_version: &PlatformVersion) -> Vec<u8> {
        strategy
            .serialize_to_bytes_with_platform_version(platform_version)
            .expect("expected to serialize")
    }

    fn deserialize(bytes: &[u8], platform_version: &PlatformVersion) -> Strategy {
        Strategy::versioned_deserialize_trusted(bytes, true, platform_version)
            .expect("expected to deserialize")
    }

    /// As an older binary decodes a strategy: the signer as an `Option` of the four maps, and
    /// the bytes after the value ignored.
    fn decode_as_older_binaries(bytes: &[u8]) -> Result<StrategyOfOlderBinaries, DecodeError> {
        bincode::borrow_decode_from_slice(bytes, PLATFORM_BINCODE_CONFIG)
            .map(|(strategy, _)| strategy)
    }

    /// A strategy with no signer, or with one holding no key of a `P2pqkh` address, has the
    /// bytes an older binary gives it.
    #[test]
    fn should_encode_a_strategy_without_p2pqkh_keys_as_older_binaries_do() {
        let platform_version = PlatformVersion::latest();
        let signer = classical_signer(&mut StdRng::seed_from_u64(1), platform_version);
        for (strategy, signer_of_older_binaries) in [
            (strategy_with(None), None),
            (
                strategy_with(Some(signer.clone())),
                Some(as_of_older_binaries(&signer)),
            ),
        ] {
            let expected = bincode::encode_to_vec(
                of_older_binaries(&strategy, signer_of_older_binaries),
                PLATFORM_BINCODE_CONFIG,
            )
            .expect("expected to encode");
            assert_eq!(serialize(&strategy, platform_version), expected);
        }
    }

    /// A strategy an older binary saved decodes, its signer holding no key of a `P2pqkh`
    /// address.
    #[test]
    fn should_read_a_strategy_an_older_binary_saved() {
        let platform_version = PlatformVersion::latest();
        let signer = classical_signer(&mut StdRng::seed_from_u64(2), platform_version);
        for expected in [strategy_with(None), strategy_with(Some(signer.clone()))] {
            let saved = bincode::encode_to_vec(
                of_older_binaries(
                    &expected,
                    expected.signer.as_ref().map(as_of_older_binaries),
                ),
                PLATFORM_BINCODE_CONFIG,
            )
            .expect("expected to encode");
            let read = deserialize(&saved, platform_version);
            if let Some(read_signer) = &read.signer {
                assert!(read_signer.p2pqkh_address_private_keys.is_empty());
                assert!(read_signer
                    .p2pqkh_address_private_keys_in_creation
                    .is_empty());
            }
            assert_eq!(read, expected);
        }
    }

    /// A strategy whose signer holds keys of `P2pqkh` addresses, committed or in creation,
    /// decodes with them.
    #[test]
    fn should_round_trip_a_strategy_whose_signer_holds_p2pqkh_keys() {
        let platform_version = PlatformVersion::latest();
        for signer in signers_with_p2pqkh_keys(&mut StdRng::seed_from_u64(3), platform_version) {
            let strategy = strategy_with(Some(signer));
            assert_eq!(
                deserialize(&serialize(&strategy, platform_version), platform_version),
                strategy
            );
        }
    }

    /// A signer holding keys of `P2pqkh` addresses and none of another size than 32 bytes keeps
    /// the bytes binaries gave it before such keys could be held.
    #[test]
    fn should_encode_a_signer_without_keys_of_other_sizes_as_p2pqkh_binaries_do() {
        let platform_version = PlatformVersion::latest();
        for signer in signers_with_p2pqkh_keys(&mut StdRng::seed_from_u64(5), platform_version) {
            let expected = bincode::encode_to_vec(
                PersistedSignerOfP2pqkhBinaries::V1(SignerOfP2pqkhBinaries {
                    private_keys: signer.private_keys.clone(),
                    private_keys_in_creation: signer.private_keys_in_creation.clone(),
                    address_private_keys: signer.address_private_keys.clone(),
                    address_private_keys_in_creation: signer
                        .address_private_keys_in_creation
                        .clone(),
                    p2pqkh_address_private_keys: signer.p2pqkh_address_private_keys.clone(),
                    p2pqkh_address_private_keys_in_creation: signer
                        .p2pqkh_address_private_keys_in_creation
                        .clone(),
                }),
                PLATFORM_BINCODE_CONFIG,
            )
            .expect("expected to encode");
            let persisted = bincode::encode_to_vec(
                super::PersistedSigner::from(Some(signer)),
                PLATFORM_BINCODE_CONFIG,
            )
            .expect("expected to encode");
            assert_eq!(persisted, expected);
        }
    }

    /// A strategy whose signer holds the private key of an `ECDSA_P384` key decodes with it,
    /// and a binary that knows the layouts up to the `P2pqkh` one refuses it rather than drop
    /// the key.
    #[test]
    fn should_round_trip_a_signer_holding_a_p384_key_and_be_refused_by_earlier_binaries() {
        let platform_version = PlatformVersion::latest();
        let signer = signer_with_a_p384_key(&mut StdRng::seed_from_u64(6), platform_version);
        assert!(!signer.private_keys_of_other_sizes.is_empty());
        let strategy = strategy_with(Some(signer.clone()));
        assert_eq!(
            deserialize(&serialize(&strategy, platform_version), platform_version),
            strategy
        );
        let persisted = bincode::encode_to_vec(
            super::PersistedSigner::from(Some(signer)),
            PLATFORM_BINCODE_CONFIG,
        )
        .expect("expected to encode");
        let refusal = bincode::decode_from_slice::<PersistedSignerOfP2pqkhBinaries, _>(
            &persisted,
            PLATFORM_BINCODE_CONFIG,
        )
        .expect_err("expected an earlier binary to refuse the signer");
        assert!(
            matches!(refusal, DecodeError::UnexpectedVariant { found: 3, .. }),
            "{refusal:?}"
        );
    }

    /// A signer holding the private key of an `ECDSA_P384` key and no key of a `P2pqkh` address
    /// whose private key is not 32 bytes keeps the bytes binaries gave it before such an
    /// address key could be held.
    #[test]
    fn should_encode_a_signer_without_address_keys_of_other_sizes_as_p384_binaries_do() {
        let platform_version = PlatformVersion::latest();
        let signer = signer_with_a_p384_key(&mut StdRng::seed_from_u64(7), platform_version);
        assert!(signer.p2pqkh_address_private_keys_of_other_sizes.is_empty());
        let expected = bincode::encode_to_vec(
            PersistedSignerOfP384Binaries::V2(SignerOfP384Binaries {
                private_keys: signer.private_keys.clone(),
                private_keys_in_creation: signer.private_keys_in_creation.clone(),
                address_private_keys: signer.address_private_keys.clone(),
                address_private_keys_in_creation: signer.address_private_keys_in_creation.clone(),
                p2pqkh_address_private_keys: signer.p2pqkh_address_private_keys.clone(),
                p2pqkh_address_private_keys_in_creation: signer
                    .p2pqkh_address_private_keys_in_creation
                    .clone(),
                private_keys_of_other_sizes: signer.private_keys_of_other_sizes.clone(),
            }),
            PLATFORM_BINCODE_CONFIG,
        )
        .expect("expected to encode");
        let persisted = bincode::encode_to_vec(
            super::PersistedSigner::from(Some(signer.clone())),
            PLATFORM_BINCODE_CONFIG,
        )
        .expect("expected to encode");
        assert_eq!(persisted, expected);
        let strategy = strategy_with(Some(signer));
        assert_eq!(
            deserialize(&serialize(&strategy, platform_version), platform_version),
            strategy
        );
    }

    /// A strategy whose signer holds the key of a `P2pqkh` address of an `ML_DSA_65_ECDSA_P384`
    /// key, whose private key is 80 bytes, decodes with it, whatever else the signer holds, and
    /// a binary that knows the layouts up to the `ECDSA_P384` one refuses it rather than drop
    /// the key.
    #[test]
    fn should_round_trip_a_signer_holding_a_composite_address_key_and_be_refused_by_earlier_binaries(
    ) {
        let platform_version = PlatformVersion::latest();
        let mut rng = StdRng::seed_from_u64(8);
        let mut with_a_p384_key = signer_with_a_p384_key(&mut rng, platform_version);
        let mut classical = classical_signer(&mut rng, platform_version);
        for signer in [&mut with_a_p384_key, &mut classical] {
            signer
                .add_random_ml_dsa_65_ecdsa_p384_address_key(&mut rng)
                .expect("expected an address");
            assert!(!signer.p2pqkh_address_private_keys_of_other_sizes.is_empty());
        }
        for signer in [with_a_p384_key, classical] {
            let strategy = strategy_with(Some(signer.clone()));
            assert_eq!(
                deserialize(&serialize(&strategy, platform_version), platform_version),
                strategy
            );
            let persisted = bincode::encode_to_vec(
                super::PersistedSigner::from(Some(signer)),
                PLATFORM_BINCODE_CONFIG,
            )
            .expect("expected to encode");
            let refusal = bincode::decode_from_slice::<PersistedSignerOfP384Binaries, _>(
                &persisted,
                PLATFORM_BINCODE_CONFIG,
            )
            .expect_err("expected an earlier binary to refuse the signer");
            assert!(
                matches!(refusal, DecodeError::UnexpectedVariant { found: 4, .. }),
                "{refusal:?}"
            );
        }
    }

    /// An older binary refuses a strategy whose signer holds keys of `P2pqkh` addresses, on
    /// the signer's tag, rather than read the classical keys and drop the others.
    #[test]
    fn should_be_refused_by_an_older_binary_when_its_signer_holds_p2pqkh_keys() {
        let platform_version = PlatformVersion::latest();
        for signer in signers_with_p2pqkh_keys(&mut StdRng::seed_from_u64(4), platform_version) {
            let bytes = serialize(&strategy_with(Some(signer)), platform_version);
            let refusal = decode_as_older_binaries(&bytes)
                .expect_err("expected an older binary to refuse the strategy");
            assert!(
                matches!(refusal, DecodeError::UnexpectedVariant { found: 2, .. }),
                "{refusal:?}"
            );
        }
        // The same reader takes a strategy without such keys, signer and all.
        let signer = classical_signer(&mut StdRng::seed_from_u64(4), platform_version);
        let bytes = serialize(&strategy_with(Some(signer.clone())), platform_version);
        let read = decode_as_older_binaries(&bytes).expect("expected an older binary to read it");
        assert_eq!(read.signer, Some(as_of_older_binaries(&signer)));
    }
}
