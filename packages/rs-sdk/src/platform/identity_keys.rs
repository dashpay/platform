//! The identity keys a wallet makes from its BIP39 seed: one key of a type at a slot, the keys a
//! new identity registers, the keys of an identity the seed reproduces, finding the identities a
//! seed registered, and the check a registration's keys must pass at the network's protocol
//! version before anything is paid.
//!
//! The derivation is dpp's (`identity::hardened_derivation`, key-wallet's Dash hardened and
//! P-384 trees),
//! which every wallet follows, so one mnemonic gives the same keys in every client. This module
//! only decides which keys a new identity registers and how its identities are found again.

use dpp::consensus::ConsensusError;
use dpp::identity::{IdentityPublicKey, KeyID, KeyType, Purpose, SecurityLevel};
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::version::PlatformVersion;

use crate::Sdk;

#[cfg(feature = "core_key_wallet")]
pub use derivation::*;

/// How many identity indices in a row may hold no identity before a search for the identities a
/// seed registered (`find_identities_from_seed`) stops.
pub const IDENTITY_GAP_LIMIT: u32 = 5;

/// The type of every key a new identity registers (`derive_new_identity_keys`). A
/// post-quantum signing key: from protocol version 16 Platform refuses new classical master
/// and transfer keys, and `ML_DSA_65` keys are unique, so an identity is found again by its
/// master key's hash (`find_identities_from_seed`).
pub const NEW_IDENTITY_KEY_TYPE: KeyType = KeyType::ML_DSA_65;

/// The keys a new identity registers, by key id (which is also the key's index in the
/// wallet): an AUTHENTICATION MASTER key, which changes the identity's keys and which an
/// identity is found by, AUTHENTICATION HIGH and CRITICAL keys for documents and contracts,
/// and a TRANSFER key for credit transfers and withdrawals.
pub const NEW_IDENTITY_KEYS: [(Purpose, SecurityLevel); 4] = [
    (Purpose::AUTHENTICATION, SecurityLevel::MASTER),
    (Purpose::AUTHENTICATION, SecurityLevel::HIGH),
    (Purpose::AUTHENTICATION, SecurityLevel::CRITICAL),
    (Purpose::TRANSFER, SecurityLevel::CRITICAL),
];

/// The key id of the key an identity is found by: the MASTER key of
/// [`NEW_IDENTITY_KEYS`].
pub const MASTER_KEY_ID: KeyID = 0;

/// Why the keys of an identity create are refused before anything is sent.
#[derive(Debug, thiserror::Error)]
pub enum IdentityCreateKeysError {
    /// The network runs a protocol version this build has no rules for, so the keys cannot be
    /// checked.
    #[error(
        "the network runs protocol version {network}, which this SDK does not know (it knows up \
         to {latest_supported}), so it cannot check the identity keys; update the SDK"
    )]
    UnknownProtocolVersion {
        /// The network's protocol version.
        network: u32,
        /// The latest protocol version this build knows.
        latest_supported: u32,
    },
    /// An identity create carrying these keys is not active at the network's protocol
    /// version: one of them is of a key type, or in a format, the network does not admit yet
    /// (dpp's `IdentityPublicKeyInCreation::identity_create_active_version_range`).
    #[error(
        "an identity create carrying these keys is active from protocol version {active_from}; \
         the network runs protocol version {network}"
    )]
    NotActive {
        /// The first protocol version an identity create carrying the keys is active at.
        active_from: u32,
        /// The network's protocol version.
        network: u32,
    },
    /// Platform's key structure check at the network's protocol version refuses the keys.
    #[error("Platform at protocol version {network} would refuse these identity keys: {error}")]
    Refused {
        /// The network's protocol version.
        network: u32,
        /// Platform's first reason, the consensus error it would give.
        error: Box<ConsensusError>,
    },
    /// The check itself failed.
    #[error("could not check the identity keys: {0}")]
    Check(#[source] Box<dpp::ProtocolError>),
    /// The network's protocol version could not be proved, so the keys cannot be checked.
    #[error("could not prove the network's protocol version to check the identity keys: {0}")]
    NetworkVersion(#[source] Box<crate::Error>),
}

/// Refuses keys that an identity create at `network_version` cannot register: keys an identity
/// create is not active with there yet (dpp's
/// `IdentityPublicKeyInCreation::identity_create_active_version_range`, the range the
/// transition's activation check uses: a key type added later, a key bound to a contract group,
/// a key in the version 1 format), or a key set Platform's key structure check of that version
/// refuses. A version this build has no tables for is refused, as the keys cannot be checked.
///
/// The check reads the keys alone. It does not tell whether a unique key is registered
/// already (to another identity, or because the identity index was used before), which only
/// the network's state shows: Platform refuses such a registration too, and charges for it.
///
/// From protocol version 16 Platform refuses the classical keys a new identity can no longer
/// register, and before it the key types that start at 16, and a registration whose keys
/// Platform refuses costs the payer: an asset-lock-funded one is charged to the lock, an
/// address-funded one to its input addresses. So a client checks the keys before it funds or
/// sends a registration.
pub fn check_identity_create_keys<'a>(
    network_version: u32,
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
) -> Result<(), IdentityCreateKeysError> {
    let platform_version = PlatformVersion::get(network_version).map_err(|_| {
        IdentityCreateKeysError::UnknownProtocolVersion {
            network: network_version,
            latest_supported: PlatformVersion::latest().protocol_version,
        }
    })?;
    let keys: Vec<IdentityPublicKeyInCreation> = keys
        .into_iter()
        .map(IdentityPublicKeyInCreation::from)
        .collect();
    let active = IdentityPublicKeyInCreation::identity_create_active_version_range(&keys);
    if !active.contains(&network_version) {
        return Err(IdentityCreateKeysError::NotActive {
            active_from: *active.start(),
            network: network_version,
        });
    }
    let result = IdentityPublicKeyInCreation::validate_identity_public_keys_structure(
        &keys,
        true,
        platform_version,
    )
    .map_err(|e| IdentityCreateKeysError::Check(Box::new(e)))?;
    match result.errors.first() {
        None => Ok(()),
        Some(error) => Err(IdentityCreateKeysError::Refused {
            network: network_version,
            error: Box::new(error.clone()),
        }),
    }
}

/// [`check_identity_create_keys`] at the protocol version the network runs as of this call
/// ([`Sdk::network_protocol_version_now`], one proved query). Refused when that version cannot
/// be proved: the version the network applies is then not known, and neither is whether it
/// takes the keys.
pub async fn check_identity_create_keys_now<'a>(
    sdk: &Sdk,
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
) -> Result<(), IdentityCreateKeysError> {
    let network_version = sdk
        .network_protocol_version_now()
        .await
        .map_err(|e| IdentityCreateKeysError::NetworkVersion(Box::new(e)))?;
    check_identity_create_keys(network_version, keys)
}

#[cfg(feature = "core_key_wallet")]
mod derivation {
    use dpp::dashcore::Network;
    use dpp::identity::hardened_derivation::{
        derive_seed_tree_identity_private_key, hardened_identity_key_path, p384_identity_key_path,
        SeedDerivationTree,
    };
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{Identity, IdentityPublicKey, KeyType};
    use dpp::ProtocolError;
    use zeroize::Zeroizing;

    use super::{IDENTITY_GAP_LIMIT, MASTER_KEY_ID, NEW_IDENTITY_KEYS, NEW_IDENTITY_KEY_TYPE};
    use crate::platform::types::identity::PublicKeyHash;
    use crate::platform::Fetch;
    use crate::{Error, Sdk};

    /// A private key derived from a wallet's seed and the data an identity holds for its key.
    pub struct DerivedIdentityKey {
        /// The private key, in the form dpp signs with: the 32 byte seed of a post-quantum key
        /// pair. Wiped on drop.
        pub private_key: Zeroizing<Vec<u8>>,
        /// The public key data of the key (`KeyType::public_key_data_from_private_key_slice`).
        pub public_key_data: Vec<u8>,
        /// The derivation path, `m/9'/coin_type'/5'/0'/key_type'/identity_index'/key_index'`.
        pub path: String,
    }

    impl std::fmt::Debug for DerivedIdentityKey {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("DerivedIdentityKey")
                .field("path", &self.path)
                .finish_non_exhaustive()
        }
    }

    /// An identity key with its private key.
    pub struct IdentityKeyWithPrivateKey {
        /// The identity key.
        pub public_key: IdentityPublicKey,
        /// Its private key, in the form dpp signs with. Wiped on drop.
        pub private_key: Zeroizing<Vec<u8>>,
    }

    impl std::fmt::Debug for IdentityKeyWithPrivateKey {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("IdentityKeyWithPrivateKey")
                .field("public_key", &self.public_key)
                .finish_non_exhaustive()
        }
    }

    /// An identity a wallet's seed registered, found by [`find_identities_from_seed`].
    #[derive(Debug, Clone)]
    pub struct FoundIdentity {
        /// The identity's index in the wallet, which its keys are derived at.
        pub identity_index: u32,
        /// The identity.
        pub identity: Identity,
    }

    /// The path dpp derives the identity key of `key_type` at `identity_index` and `key_index`
    /// at, in the tree it places the type in (`KeyType::seed_derivation_tree`), or
    /// [`Error::InvalidRequest`] when it derives none there: a key type neither tree derives,
    /// an index of 2^31 or more.
    fn identity_key_path(
        network: Network,
        key_type: KeyType,
        identity_index: u32,
        key_index: u32,
    ) -> Result<String, Error> {
        let path = match key_type.seed_derivation_tree() {
            Some(SeedDerivationTree::Hardened(_)) => {
                hardened_identity_key_path(network, key_type, identity_index, key_index)
                    .map(|path| path.path().to_string())
            }
            Some(SeedDerivationTree::P384) => {
                p384_identity_key_path(network, identity_index, key_index)
                    .map(|path| path.path().to_string())
            }
            None => {
                return Err(Error::InvalidRequest(format!(
                    "{key_type} identity keys are not derived from the seed alone"
                )))
            }
        };
        path.map_err(|error| match error {
            ProtocolError::Generic(message) => Error::InvalidRequest(message),
            other => Error::InvalidRequest(other.to_string()),
        })
    }

    /// Derives from a wallet's 64 byte BIP39 seed the identity key of `key_type` at
    /// `identity_index` and `key_index`, in the tree dpp places the type in: its private key
    /// (dpp's `derive_seed_tree_identity_private_key`, in the size dpp takes for the type) and
    /// its public key data. A key type neither tree derives (`KeyType::seed_derivation_tree`:
    /// the secp256k1 family, BLS, the script hash) and an index of 2^31 or more are refused as
    /// [`Error::InvalidRequest`].
    pub fn derive_identity_key(
        seed: &[u8; 64],
        network: Network,
        key_type: KeyType,
        identity_index: u32,
        key_index: u32,
    ) -> Result<DerivedIdentityKey, Error> {
        let path = identity_key_path(network, key_type, identity_index, key_index)?;
        let private_key = derive_seed_tree_identity_private_key(
            seed,
            network,
            key_type,
            identity_index,
            key_index,
        )?;
        let public_key_data = public_key_data(key_type, &private_key, network)?;
        Ok(DerivedIdentityKey {
            private_key,
            public_key_data,
            path,
        })
    }

    /// The public key data of `private_key`, in a frame of its own. Post-quantum key
    /// generation needs large stack buffers, and the wasm32 stack is small: kept apart, they are
    /// never on the stack together with a caller's own buffers (signing, among them).
    #[inline(never)]
    fn public_key_data(
        key_type: KeyType,
        private_key: &[u8],
        network: Network,
    ) -> Result<Vec<u8>, ProtocolError> {
        key_type.public_key_data_from_private_key_slice(private_key, network)
    }

    /// The keys the identity at `identity_index` of a wallet registers when it is created, each
    /// with its private key: the [`NEW_IDENTITY_KEYS`], of [`NEW_IDENTITY_KEY_TYPE`], each
    /// derived at its key id ([`derive_identity_key`]). Sign the identity create with the
    /// private keys, which prove possession of each key.
    pub fn derive_new_identity_keys(
        seed: &[u8; 64],
        network: Network,
        identity_index: u32,
    ) -> Result<Vec<IdentityKeyWithPrivateKey>, Error> {
        NEW_IDENTITY_KEYS
            .iter()
            .zip(0..)
            .map(|(&(purpose, security_level), key_id)| {
                let derived = derive_identity_key(
                    seed,
                    network,
                    NEW_IDENTITY_KEY_TYPE,
                    identity_index,
                    key_id,
                )?;
                Ok(IdentityKeyWithPrivateKey {
                    public_key: IdentityPublicKeyV0 {
                        id: key_id,
                        purpose,
                        security_level,
                        contract_bounds: None,
                        key_type: NEW_IDENTITY_KEY_TYPE,
                        read_only: false,
                        data: derived.public_key_data.into(),
                        disabled_at: None,
                    }
                    .into(),
                    private_key: derived.private_key,
                })
            })
            .collect()
    }

    /// The keys among `public_keys` of the identity at `identity_index` of a wallet that the
    /// wallet's seed reproduces and a signer signs with, each with its private key: an enabled
    /// key of a type a private key signs for (`KeyType::signs_with_private_key`), at a type and
    /// key id the seed derives a key at, whose data is that key's ([`derive_identity_key`]). The
    /// others (a key added from elsewhere, an encryption key, a key type the seed does not
    /// derive, a key id of 2^31 or more, a disabled key) are left out. An identity index of
    /// 2^31 or more is refused as [`Error::InvalidRequest`].
    pub fn derive_identity_signing_keys<'a>(
        seed: &[u8; 64],
        network: Network,
        identity_index: u32,
        public_keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
    ) -> Result<Vec<IdentityKeyWithPrivateKey>, Error> {
        identity_key_path(
            network,
            NEW_IDENTITY_KEY_TYPE,
            identity_index,
            MASTER_KEY_ID,
        )?;
        let mut found = Vec::new();
        for public_key in public_keys {
            if public_key.disabled_at().is_some()
                || !public_key.key_type().signs_with_private_key()
                || identity_key_path(
                    network,
                    public_key.key_type(),
                    identity_index,
                    public_key.id(),
                )
                .is_err()
            {
                continue;
            }
            let derived = derive_identity_key(
                seed,
                network,
                public_key.key_type(),
                identity_index,
                public_key.id(),
            )?;
            if derived.public_key_data == public_key.data().as_slice() {
                found.push(IdentityKeyWithPrivateKey {
                    public_key: public_key.clone(),
                    private_key: derived.private_key,
                });
            }
        }
        Ok(found)
    }

    /// The hash an identity is found by when the seed registered it at `identity_index`: the
    /// hash of its MASTER key ([`MASTER_KEY_ID`], of [`NEW_IDENTITY_KEY_TYPE`]).
    pub fn master_key_hash(
        seed: &[u8; 64],
        network: Network,
        identity_index: u32,
    ) -> Result<[u8; 20], Error> {
        let derived = derive_identity_key(
            seed,
            network,
            NEW_IDENTITY_KEY_TYPE,
            identity_index,
            MASTER_KEY_ID,
        )?;
        let (purpose, security_level) = NEW_IDENTITY_KEYS[MASTER_KEY_ID as usize];
        let key: IdentityPublicKey = IdentityPublicKeyV0 {
            id: MASTER_KEY_ID,
            purpose,
            security_level,
            contract_bounds: None,
            key_type: NEW_IDENTITY_KEY_TYPE,
            read_only: false,
            data: derived.public_key_data.into(),
            disabled_at: None,
        }
        .into();
        Ok(key.public_key_hash()?)
    }

    /// The identities a wallet's seed registered ([`derive_new_identity_keys`]), found by
    /// their MASTER key's hash ([`master_key_hash`]), a unique key Platform indexes, from
    /// identity index `start_index` on, in index order. The search stops after `gap_limit`
    /// indices in a row hold no identity ([`IDENTITY_GAP_LIMIT`] when `None`); a gap limit of 0
    /// is refused.
    ///
    /// Each index costs a key derivation and a proved query, one after the other, and an
    /// identity found starts the count of empty indices again: a search does as many as the
    /// identities it finds plus `gap_limit`. A caller that wants shorter calls passes a small gap
    /// limit and goes on from the index after the last identity found.
    ///
    /// Proofs authenticate the answers, not the questions: the node answering learns the hash
    /// of each master key asked for, the empty indices at the end included, so it can link the
    /// identities found in one search, and recognise an identity registered later at an index
    /// it was asked about. An app that needs its identities kept apart asks a node it trusts
    /// with that.
    pub async fn find_identities_from_seed(
        sdk: &Sdk,
        seed: &[u8; 64],
        start_index: u32,
        gap_limit: Option<u32>,
    ) -> Result<Vec<FoundIdentity>, Error> {
        let gap_limit = gap_limit.unwrap_or(IDENTITY_GAP_LIMIT);
        if gap_limit == 0 {
            return Err(Error::InvalidRequest(
                "the gap limit of an identity search must be at least 1".to_string(),
            ));
        }
        let mut found: Vec<FoundIdentity> = Vec::new();
        let mut empty_in_a_row = 0;
        let mut identity_index = start_index;
        while empty_in_a_row < gap_limit {
            let hash = master_key_hash(seed, sdk.network, identity_index)?;
            match Identity::fetch(sdk, PublicKeyHash(hash)).await? {
                Some(identity) => {
                    empty_in_a_row = 0;
                    found.push(FoundIdentity {
                        identity_index,
                        identity,
                    });
                }
                None => empty_in_a_row += 1,
            }
            identity_index = identity_index.checked_add(1).ok_or_else(|| {
                Error::InvalidRequest("the identity search ran out of identity indices".to_string())
            })?;
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{KeyType, Purpose, SecurityLevel};
    use dpp::util::ml_dsa_65;

    fn key(
        id: u32,
        key_type: KeyType,
        security_level: SecurityLevel,
        data: Vec<u8>,
    ) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id,
            purpose: Purpose::AUTHENTICATION,
            security_level,
            contract_bounds: None,
            key_type,
            read_only: false,
            data: data.into(),
            disabled_at: None,
        }
        .into()
    }

    /// A secp256k1 master key passes at protocol version 15 and is refused from 16; an
    /// ML_DSA_65 master key passes at 16.
    #[test]
    fn should_refuse_a_secp256k1_master_key_only_from_protocol_version_16() {
        let secp256k1 = key(
            0,
            KeyType::ECDSA_SECP256K1,
            SecurityLevel::MASTER,
            vec![2; 33],
        );
        assert!(check_identity_create_keys(15, [&secp256k1]).is_ok());
        let refused = check_identity_create_keys(16, [&secp256k1]);
        assert!(
            matches!(
                refused,
                Err(IdentityCreateKeysError::Refused { network: 16, .. })
            ),
            "{refused:?}"
        );

        let ml_dsa_65 = key(
            0,
            KeyType::ML_DSA_65,
            SecurityLevel::MASTER,
            ml_dsa_65::public_key_from_seed(&[3; 32]),
        );
        assert!(check_identity_create_keys(16, [&ml_dsa_65]).is_ok());
    }

    /// A key of a type that starts at protocol version 16 is refused at 15.
    #[test]
    fn should_refuse_a_key_type_that_does_not_exist_yet_at_the_networks_version() {
        let ml_dsa_65 = key(
            0,
            KeyType::ML_DSA_65,
            SecurityLevel::MASTER,
            ml_dsa_65::public_key_from_seed(&[3; 32]),
        );
        let refused = check_identity_create_keys(15, [&ml_dsa_65]);
        assert!(
            matches!(
                refused,
                Err(IdentityCreateKeysError::NotActive {
                    active_from: 16,
                    network: 15
                })
            ),
            "{refused:?}"
        );
    }

    /// A key in the version 1 format, the one that carries a budget, is refused at protocol
    /// version 13 though its key types exist there and the key structure check of 13 takes the
    /// set: an identity create carrying one is active from 14, where the same keys pass.
    #[test]
    fn should_refuse_a_budgeted_key_before_protocol_version_14() {
        use dpp::identity::identity_public_key::v1::IdentityPublicKeyV1;
        let master = key(
            0,
            KeyType::ECDSA_SECP256K1,
            SecurityLevel::MASTER,
            vec![2; 33],
        );
        let budgeted: IdentityPublicKey = IdentityPublicKeyV1 {
            id: 1,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type: KeyType::ECDSA_SECP256K1,
            read_only: false,
            data: vec![3; 33].into(),
            disabled_at: None,
            total_budget: Some(1_000_000),
            expires_at: None,
        }
        .into();
        let refused = check_identity_create_keys(13, [&master, &budgeted]);
        assert!(
            matches!(
                refused,
                Err(IdentityCreateKeysError::NotActive {
                    active_from: 14,
                    network: 13
                })
            ),
            "{refused:?}"
        );
        check_identity_create_keys(14, [&master, &budgeted]).expect("active from 14");
    }

    /// Platform's refusal reaches the caller as the consensus error it would give, with its
    /// code.
    #[test]
    fn should_carry_platforms_consensus_error_in_a_refusal() {
        use dpp::consensus::codes::ErrorWithCode;
        let secp256k1 = key(
            0,
            KeyType::ECDSA_SECP256K1,
            SecurityLevel::MASTER,
            vec![2; 33],
        );
        let Err(IdentityCreateKeysError::Refused { network: 16, error }) =
            check_identity_create_keys(16, [&secp256k1])
        else {
            panic!("expected a refusal at 16");
        };
        assert_ne!(ErrorWithCode::code(&*error), 0);
    }

    #[test]
    fn should_refuse_a_network_version_this_build_does_not_know() {
        let secp256k1 = key(
            0,
            KeyType::ECDSA_SECP256K1,
            SecurityLevel::MASTER,
            vec![2; 33],
        );
        assert!(matches!(
            check_identity_create_keys(u32::MAX, [&secp256k1]),
            Err(IdentityCreateKeysError::UnknownProtocolVersion {
                network: u32::MAX,
                ..
            })
        ));
    }

    #[cfg(feature = "core_key_wallet")]
    mod derivation {
        use super::super::*;
        use dpp::dashcore::Network;
        use dpp::identity::identity_public_key::accessors::v0::{
            IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
        };
        use dpp::identity::{KeyType, SecurityLevel};
        use dpp::key_wallet::Mnemonic;
        use dpp::version::PlatformVersion;

        // key-wallet's `derivation_hardened` test mnemonic
        const MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon abandon abandon \
                                abandon abandon abandon about";

        fn seed() -> [u8; 64] {
            *Mnemonic::from_phrase(MNEMONIC)
                .expect("valid mnemonic")
                .to_seed("")
        }

        /// The key key-wallet, dpp and the Rust wallet pin: testnet ML_DSA_65 at identity 1,
        /// key 2.
        #[test]
        fn should_derive_the_key_every_wallet_pins() {
            let derived = derive_identity_key(&seed(), Network::Testnet, KeyType::ML_DSA_65, 1, 2)
                .expect("derives");
            assert_eq!(derived.path, "m/9'/1'/5'/0'/5'/1'/2'");
            assert_eq!(
                hex::encode(&*derived.private_key),
                "47ec49862f0eff151083bbf7c09bb6dca920fc7050bcbc91120028f58f061fdf"
            );
            assert_eq!(
                derived.public_key_data,
                KeyType::ML_DSA_65
                    .public_key_data_from_private_key_slice(&derived.private_key, Network::Testnet)
                    .expect("public key data")
            );
        }

        /// A key the seed derives in the P-384 tree, and one in the hardened tree that is not a
        /// post-quantum signing key, at the paths and with the private keys dpp pins
        /// (`hardened_derivation::tests`).
        #[test]
        fn should_derive_the_keys_of_both_seed_trees_dpp_pins() {
            for (network, key_type, identity_index, key_index, path, private_key) in [
                (
                    Network::Mainnet,
                    KeyType::ECDSA_P384,
                    0,
                    0,
                    "m/9'/5'/5'/0'/10'/0'/0'",
                    "6b2093d435d053097917a9984f633aaea89c5f7963aeca304267f4db391077e3ad7d2fe76177e3d7608480db6c7aec95",
                ),
                (
                    Network::Mainnet,
                    KeyType::ML_DSA_65_ECDSA_P384,
                    0,
                    0,
                    "m/9'/5'/5'/0'/11'/0'/0'",
                    "691fe6336c332b8b4e4c15e7e1deb170c0c80a4e3b3adac05f1f612a2ffbb2b9b71ef91d32ae3c6763af3897275b4b701e0d2fdf1c2a88b362ccdf8bacba63efbc458bdf52a09d7d6863cf0bc8216fe9",
                ),
            ] {
                let derived =
                    derive_identity_key(&seed(), network, key_type, identity_index, key_index)
                        .expect("derives");
                assert_eq!(derived.path, path, "{key_type}");
                assert_eq!(hex::encode(&*derived.private_key), private_key, "{key_type}");
                assert_eq!(
                    derived.public_key_data,
                    key_type
                        .public_key_data_from_private_key_slice(&derived.private_key, network)
                        .expect("public key data"),
                    "{key_type}"
                );
            }
        }

        /// A signer rebuilt from the seed holds the signing keys it reproduces and leaves out
        /// an encryption key, which no private key signs for, though the seed reproduces it.
        #[test]
        fn should_leave_an_encryption_key_out_of_the_signing_keys() {
            let keys = derive_new_identity_keys(&seed(), Network::Testnet, 0).expect("derives");
            let mut public_keys: Vec<IdentityPublicKey> =
                keys.iter().map(|key| key.public_key.clone()).collect();
            let ml_kem = derive_identity_key(&seed(), Network::Testnet, KeyType::ML_KEM_768, 0, 4)
                .expect("derives");
            let mut encryption = public_keys[1].clone();
            encryption.set_id(4);
            encryption.set_key_type(KeyType::ML_KEM_768);
            encryption.set_data(ml_kem.public_key_data.into());
            public_keys.push(encryption);
            let signing = derive_identity_signing_keys(&seed(), Network::Testnet, 0, &public_keys)
                .expect("derives");
            assert_eq!(signing.len(), 4);
            assert!(signing
                .iter()
                .all(|key| key.public_key.key_type() == KeyType::ML_DSA_65));
        }

        #[test]
        fn should_refuse_a_key_type_the_hardened_tree_does_not_derive() {
            assert!(
                derive_identity_key(&seed(), Network::Testnet, KeyType::ECDSA_SECP256K1, 0, 0)
                    .is_err()
            );
        }

        /// A new identity registers four ML_DSA_65 keys, the key id being the key's index, and
        /// Platform at the latest protocol version takes them.
        #[test]
        fn should_derive_new_identity_keys_platform_takes() {
            let keys = derive_new_identity_keys(&seed(), Network::Testnet, 1).expect("derives");
            assert_eq!(keys.len(), 4);
            for (key, (&(purpose, security_level), key_id)) in
                keys.iter().zip(NEW_IDENTITY_KEYS.iter().zip(0u32..))
            {
                assert_eq!(key.public_key.id(), key_id);
                assert_eq!(key.public_key.purpose(), purpose);
                assert_eq!(key.public_key.security_level(), security_level);
                assert_eq!(key.public_key.key_type(), KeyType::ML_DSA_65);
                let derived =
                    derive_identity_key(&seed(), Network::Testnet, KeyType::ML_DSA_65, 1, key_id)
                        .expect("derives");
                assert_eq!(key.private_key, derived.private_key);
                assert_eq!(key.public_key.data().as_slice(), derived.public_key_data);
            }
            check_identity_create_keys(
                PlatformVersion::latest().protocol_version,
                keys.iter().map(|key| &key.public_key),
            )
            .expect("Platform takes the keys");
        }

        /// The seed reproduces the keys it registered, and not a key of another identity index
        /// or a key it did not derive.
        #[test]
        fn should_reproduce_only_the_keys_the_seed_derived_at_the_identity_index() {
            let keys = derive_new_identity_keys(&seed(), Network::Testnet, 0).expect("derives");
            let public_keys: Vec<IdentityPublicKey> =
                keys.iter().map(|key| key.public_key.clone()).collect();

            let reproduced =
                derive_identity_signing_keys(&seed(), Network::Testnet, 0, &public_keys)
                    .expect("derives");
            assert_eq!(reproduced.len(), 4);
            for (reproduced, key) in reproduced.iter().zip(&keys) {
                assert_eq!(reproduced.public_key, key.public_key);
                assert_eq!(reproduced.private_key, key.private_key);
            }

            let other_index =
                derive_identity_signing_keys(&seed(), Network::Testnet, 1, &public_keys)
                    .expect("derives");
            assert!(other_index.is_empty());

            let mut foreign = public_keys[1].clone();
            foreign.set_data(vec![9; foreign.data().len()].into());
            let secp256k1 = super::key(
                5,
                KeyType::ECDSA_SECP256K1,
                SecurityLevel::HIGH,
                vec![2; 33],
            );
            assert!(derive_identity_signing_keys(
                &seed(),
                Network::Testnet,
                0,
                [&foreign, &secp256k1]
            )
            .expect("derives")
            .is_empty());
        }

        /// A key whose id is no index of a hardened child (2^31 or more) is left out, and the
        /// keys the seed reproduces are still found; an identity index that is no index of a
        /// hardened child, and a key type the tree does not derive, are invalid requests.
        #[test]
        fn should_skip_a_key_id_the_tree_cannot_reach_and_refuse_invalid_requests() {
            let keys = derive_new_identity_keys(&seed(), Network::Testnet, 0).expect("derives");
            let mut public_keys: Vec<IdentityPublicKey> =
                keys.iter().map(|key| key.public_key.clone()).collect();
            let mut out_of_reach = public_keys[1].clone();
            out_of_reach.set_id(1 << 31);
            public_keys.push(out_of_reach);
            let reproduced =
                derive_identity_signing_keys(&seed(), Network::Testnet, 0, &public_keys)
                    .expect("derives");
            assert_eq!(reproduced.len(), 4);

            assert!(matches!(
                derive_identity_signing_keys(&seed(), Network::Testnet, 1 << 31, &public_keys),
                Err(crate::Error::InvalidRequest(_))
            ));
            assert!(matches!(
                derive_identity_key(&seed(), Network::Testnet, KeyType::ECDSA_SECP256K1, 0, 0),
                Err(crate::Error::InvalidRequest(_))
            ));
            assert!(matches!(
                derive_identity_key(&seed(), Network::Testnet, KeyType::ML_DSA_65, 0, 1 << 31),
                Err(crate::Error::InvalidRequest(_))
            ));
        }

        /// An identity is found by the hash of the MASTER key it registered.
        #[test]
        fn should_find_an_identity_by_its_registered_master_key_hash() {
            use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
            let keys = derive_new_identity_keys(&seed(), Network::Testnet, 3).expect("derives");
            assert_eq!(
                master_key_hash(&seed(), Network::Testnet, 3).expect("derives"),
                keys[MASTER_KEY_ID as usize]
                    .public_key
                    .public_key_hash()
                    .expect("a hash")
            );
        }
    }

    #[cfg(all(feature = "core_key_wallet", feature = "mocks"))]
    mod search {
        use super::super::*;
        use crate::platform::types::identity::PublicKeyHash;
        use crate::SdkBuilder;
        use dpp::dashcore::Network;
        use dpp::identity::accessors::IdentityGettersV0;
        use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
        use dpp::identity::v0::IdentityV0;
        use dpp::identity::Identity;
        use dpp::key_wallet::Mnemonic;
        use dpp::prelude::Identifier;

        const MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon abandon abandon \
                                abandon abandon abandon about";

        fn seed() -> [u8; 64] {
            *Mnemonic::from_phrase(MNEMONIC)
                .expect("valid mnemonic")
                .to_seed("")
        }

        fn identity_at(identity_index: u32) -> Identity {
            let keys = derive_new_identity_keys(&seed(), Network::Testnet, identity_index)
                .expect("derives");
            Identity::V0(IdentityV0 {
                id: Identifier::new([identity_index as u8 + 1; 32]),
                public_keys: keys
                    .into_iter()
                    .map(|key| (key.public_key.id(), key.public_key))
                    .collect(),
                balance: 0,
                revision: 0,
            })
        }

        /// The search finds the identities at indices 0 and 2, steps over the empty index 1,
        /// and stops after two empty indices in a row (3 and 4); it asks for no index after.
        #[tokio::test]
        async fn should_find_the_identities_up_to_the_gap_limit() {
            let mut sdk = SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .build()
                .expect("mock sdk");
            for identity_index in 0..=4 {
                let hash =
                    master_key_hash(&seed(), Network::Testnet, identity_index).expect("derives");
                let answer = matches!(identity_index, 0 | 2).then(|| identity_at(identity_index));
                sdk.mock()
                    .expect_fetch(PublicKeyHash(hash), answer)
                    .await
                    .expect("expect the lookup");
            }

            let found = find_identities_from_seed(&sdk, &seed(), 0, Some(2))
                .await
                .expect("searches");
            let found: Vec<(u32, Identifier)> = found
                .iter()
                .map(|found| (found.identity_index, found.identity.id()))
                .collect();
            assert_eq!(
                found,
                vec![(0, identity_at(0).id()), (2, identity_at(2).id())]
            );
        }

        #[tokio::test]
        async fn should_refuse_a_gap_limit_of_zero() {
            let sdk = SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .build()
                .expect("mock sdk");
            assert!(find_identities_from_seed(&sdk, &seed(), 0, Some(0))
                .await
                .is_err());
        }
    }
}
