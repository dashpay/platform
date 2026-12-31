//! The identity keys a wallet makes from its BIP39 seed: one key of a type at a slot, the keys a
//! new identity registers, the keys of an identity the seed reproduces, finding the identities a
//! seed registered, and the check a registration's keys must pass at the network's protocol
//! version before anything is paid.
//!
//! The derivation is dpp's (`identity::hardened_derivation`, key-wallet's Dash hardened and
//! P-384 trees),
//! which every wallet follows, so one mnemonic gives the same keys in every client. This module
//! only decides which keys a new identity registers and how its identities are found again:
//! which MASTER keys an identity index is looked up by (`master_key_types`,
//! `master_key_hashes`, then `hash_only_master_key_hashes`), and when the index counts as empty
//! (`look_up_seed_identity_index`). The Rust wallet (`rs-platform-wallet`) and the
//! JavaScript SDK both find identities through these, so they agree on which identity indices
//! a seed has used.
//!
//! To find an identity a wallet registered before protocol version 16 with the secp256k1
//! MASTER key of DIP-9's BIP32 path, `master_key_hash_of_type` derives that key's private key
//! for the length of the call and hashes its public key. It does not return the private key
//! or give it to a signer: the keys this module signs with are those of the seed's hardened
//! and P-384 trees.

use dpp::consensus::state::identity::identity_public_key_already_expired_error::IdentityPublicKeyAlreadyExpiredError;
use dpp::consensus::ConsensusError;
use dpp::fee::Credits;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
use dpp::identity::{IdentityPublicKey, KeyID, KeyType, Purpose, SecurityLevel, TimestampMillis};
use dpp::state_transition::public_key_in_creation::{
    IdentityPublicKeyInCreation, TemporaryClassicalKeyBounds,
};
use dpp::version::PlatformVersion;
use dpp::ProtocolError;

use crate::{Error, Sdk};

#[cfg(feature = "core_key_wallet")]
pub use derivation::*;

/// How many identity indices in a row may hold no identity before a search for the identities a
/// seed registered (`find_identities_from_seed`) stops.
pub const IDENTITY_GAP_LIMIT: u32 = 5;

/// The keys a new identity registers, by key id (which is also the key's index in the
/// wallet), each with its purpose, security level and type. All are post-quantum signing keys:
/// from protocol version 16 identities move to them. (Platform still takes ECDSA_SECP256K1 keys
/// for now, a master key included, for applications that have not moved.)
///
/// | key id | purpose        | level    | type                   | signs                          |
/// |--------|----------------|----------|------------------------|--------------------------------|
/// | 0      | AUTHENTICATION | MASTER   | `ML_DSA_65_ECDSA_P384` | identity updates; finds it     |
/// | 1      | AUTHENTICATION | HIGH     | `ML_DSA_44`            | documents                      |
/// | 2      | AUTHENTICATION | CRITICAL | `ML_DSA_65`            | contracts, tokens              |
/// | 3      | TRANSFER       | CRITICAL | `ML_DSA_65`            | credit transfers, withdrawals  |
///
/// The MASTER key is a composite of ML-DSA-65 and ECDSA P-384, both halves verified, and
/// unique, so an identity is found again by its hash (`find_identities_from_seed`). The HIGH
/// key signs most often, so it takes the smallest post-quantum signature, ML-DSA-44's 2,420
/// bytes.
///
/// Where the network has the key exchange contract ([`has_key_exchange_contract`]), a new
/// identity registers after these the two keys it holds for key exchanges, at
/// [`NEW_IDENTITY_KEY_EXCHANGE_RECIPIENT_KEY_ID`] and [`NEW_IDENTITY_KEY_EXCHANGE_SIGNING_KEY_ID`]
/// (`derive_new_identity_keys`): six keys, which fill an identity create.
pub const NEW_IDENTITY_KEYS: [(Purpose, SecurityLevel, KeyType); 4] = [
    (
        Purpose::AUTHENTICATION,
        SecurityLevel::MASTER,
        KeyType::ML_DSA_65_ECDSA_P384,
    ),
    (
        Purpose::AUTHENTICATION,
        SecurityLevel::HIGH,
        KeyType::ML_DSA_44,
    ),
    (
        Purpose::AUTHENTICATION,
        SecurityLevel::CRITICAL,
        KeyType::ML_DSA_65,
    ),
    (
        Purpose::TRANSFER,
        SecurityLevel::CRITICAL,
        KeyType::ML_DSA_65,
    ),
];

/// The type of the MASTER key a new identity registers ([`NEW_IDENTITY_KEYS`] at
/// [`MASTER_KEY_ID`]): the type an identity index is looked up by first
/// (`master_key_types`).
pub const NEW_IDENTITY_MASTER_KEY_TYPE: KeyType = NEW_IDENTITY_KEYS[MASTER_KEY_ID as usize].2;

/// The key id of the key an identity is found by: the MASTER key of
/// [`NEW_IDENTITY_KEYS`].
pub const MASTER_KEY_ID: KeyID = 0;

/// The key id of the key key exchanges are written to, in a new identity that registers its
/// key exchange keys: the one after [`NEW_IDENTITY_KEYS`].
pub const NEW_IDENTITY_KEY_EXCHANGE_RECIPIENT_KEY_ID: KeyID = NEW_IDENTITY_KEYS.len() as KeyID;

/// The key id of the key that signs the key exchanges a new identity writes, in a new identity
/// that registers its key exchange keys: the one after the recipient key.
pub const NEW_IDENTITY_KEY_EXCHANGE_SIGNING_KEY_ID: KeyID =
    NEW_IDENTITY_KEY_EXCHANGE_RECIPIENT_KEY_ID + 1;

/// Whether a network at `platform_version` has the key exchange contract, read from that
/// version's system contracts: where it does, a new identity registers its key exchange keys
/// (`derive_new_identity_keys`), and an identity created before may add them.
pub fn has_key_exchange_contract(platform_version: &PlatformVersion) -> bool {
    platform_version.system_data_contracts.key_exchange != 0
}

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
    /// A key is disabled. A key a new identity registers cannot say so, so Platform would
    /// register it enabled (dpp's `IdentityPublicKeyInCreation::from_enabled_keys`).
    #[error("key {key_id} is disabled, and a new identity would register it as an enabled key")]
    DisabledKey {
        /// The disabled key.
        key_id: KeyID,
    },
    /// Platform's key structure or expiry check refuses the keys.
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
    /// The network's protocol version or block time could not be proved.
    #[error("could not prove the network's protocol version to check the identity keys: {0}")]
    NetworkVersion(#[source] Box<crate::Error>),
}

/// Refuses keys that an identity create at `network_version` cannot register: keys an identity
/// create is not active with there yet (dpp's
/// `IdentityPublicKeyInCreation::identity_create_active_version_range`, the range the
/// transition's activation check uses: a key type added later, a key bound to a contract group,
/// a key in the version 1 format), a key that is disabled, or a key set Platform's key structure
/// check of that version refuses. A version this build has no tables for is refused, as the keys
/// cannot be checked.
///
/// This offline check cannot bound expiry relative to a block. Before funding, use
/// [`check_identity_create_keys_now`].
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
    check_identity_create_keys_structure(network_version, keys).map(|_| ())
}

fn check_identity_create_keys_structure<'a>(
    network_version: u32,
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
) -> Result<&'static PlatformVersion, IdentityCreateKeysError> {
    let platform_version = PlatformVersion::get(network_version).map_err(|_| {
        IdentityCreateKeysError::UnknownProtocolVersion {
            network: network_version,
            latest_supported: PlatformVersion::latest().protocol_version,
        }
    })?;
    let keys =
        IdentityPublicKeyInCreation::from_enabled_keys(keys).map_err(|error| match error {
            ProtocolError::PublicKeyIsDisabledError(error) => {
                IdentityCreateKeysError::DisabledKey {
                    key_id: error.public_key_id(),
                }
            }
            error => IdentityCreateKeysError::Check(Box::new(error)),
        })?;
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
        None => Ok(platform_version),
        Some(error) => Err(IdentityCreateKeysError::Refused {
            network: network_version,
            error: Box::new(error.clone()),
        }),
    }
}

enum TemporaryKeyError {
    Refused(Box<ConsensusError>),
    Check(Box<ProtocolError>),
    MissingProvedTime(KeyID),
}

impl From<TemporaryKeyError> for Error {
    fn from(error: TemporaryKeyError) -> Self {
        match error {
            TemporaryKeyError::Refused(error) => {
                Error::Protocol(ProtocolError::ConsensusError(error))
            }
            TemporaryKeyError::Check(error) => Error::Protocol(*error),
            TemporaryKeyError::MissingProvedTime(id) => Error::InvalidProvedResponse(format!(
                "cannot check the expiry of temporary key {id}: proved no block time"
            )),
        }
    }
}

/// An extension may revive a key. Check the resulting timestamp without copying key material.
fn expired_key_error(
    id: KeyID,
    expires_at: Option<TimestampMillis>,
    proved_time: Option<TimestampMillis>,
) -> Option<ConsensusError> {
    let expiry = expires_at?;
    let time = proved_time?;
    (time >= expiry).then(|| IdentityPublicKeyAlreadyExpiredError::new(id, expiry, time).into())
}

/// Check the resulting limits, including each unchanged limit. Every expiring key must
/// expire strictly after the proved block time when known. Temporary classical keys also
/// require a proved time and must stay within the budget and lifetime bounds.
/// The block taking the transition can only move the upper expiry bound later.
pub fn check_temporary_key_limits(
    key: &IdentityPublicKey,
    total_budget: Option<Credits>,
    expires_at: Option<TimestampMillis>,
    proved_time: Option<TimestampMillis>,
    platform_version: &PlatformVersion,
) -> Result<(), Error> {
    validate_temporary_key_limits(key, total_budget, expires_at, proved_time, platform_version)
        .map_err(Into::into)
}

fn validate_temporary_key_limits(
    key: &IdentityPublicKey,
    total_budget: Option<Credits>,
    expires_at: Option<TimestampMillis>,
    proved_time: Option<TimestampMillis>,
    platform_version: &PlatformVersion,
) -> Result<(), TemporaryKeyError> {
    let expiry = expires_at.or(key.expires_at());
    // Drive checks that the key is still usable before enforcing the temporary bounds.
    if let Some(error) = expired_key_error(key.id(), expiry, proved_time) {
        return Err(TemporaryKeyError::Refused(Box::new(error)));
    }
    let Some(bounds) = TemporaryClassicalKeyBounds::for_key(key, platform_version)
        .map_err(|error| TemporaryKeyError::Check(Box::new(error)))?
    else {
        return Ok(());
    };
    if let Some(error) = bounds.budget_error(key.id(), total_budget.or(key.total_budget())) {
        return Err(TemporaryKeyError::Refused(Box::new(error.into())));
    }
    let time = proved_time.ok_or_else(|| TemporaryKeyError::MissingProvedTime(key.id()))?;
    if let Some(error) = bounds.expiry_error(key.id(), expiry, time) {
        return Err(TemporaryKeyError::Refused(Box::new(error.into())));
    }
    Ok(())
}

/// Check the keys an identity update adds before requesting a nonce or signing: none is
/// disabled, as the update would add it enabled, and their limits. Only an expiring key can need
/// the network's current limits and proved time.
pub async fn check_added_key_limits_now(
    sdk: &Sdk,
    keys: &[IdentityPublicKey],
) -> Result<(), Error> {
    keys.iter()
        .try_for_each(IdentityPublicKeyInCreation::refuse_disabled)?;
    if !keys.iter().any(|key| key.expires_at().is_some()) {
        return Ok(());
    }
    let version = PlatformVersion::get(sdk.network_protocol_version_now().await?)?;
    let time = sdk.verified_block_time_ms();
    keys.iter()
        .try_for_each(|key| check_temporary_key_limits(key, None, None, time, version))
}

/// [`check_identity_create_keys`] and the key expiry check at the network version
/// and time proved by one query. Returns the version for the wallet's own admission rules.
pub async fn check_identity_create_keys_and_version_now<'a>(
    sdk: &Sdk,
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
) -> Result<u32, IdentityCreateKeysError> {
    let network = sdk
        .network_protocol_version_now()
        .await
        .map_err(|e| IdentityCreateKeysError::NetworkVersion(Box::new(e)))?;
    let keys: Vec<_> = keys.into_iter().collect();
    let version = check_identity_create_keys_structure(network, keys.iter().copied())?;
    let proved_time = sdk.verified_block_time_ms();
    for key in keys {
        validate_temporary_key_limits(key, None, None, proved_time, version).map_err(|error| {
            match error {
                TemporaryKeyError::Refused(error) => {
                    IdentityCreateKeysError::Refused { network, error }
                }
                TemporaryKeyError::Check(error) => IdentityCreateKeysError::Check(error),
                missing @ TemporaryKeyError::MissingProvedTime(_) => {
                    IdentityCreateKeysError::NetworkVersion(Box::new(missing.into()))
                }
            }
        })?;
    }
    Ok(network)
}

/// [`check_identity_create_keys`] including key expiry, at the network's version and time
/// ([`Sdk::network_protocol_version_now`], one proved query). Refused when that version cannot
/// be proved: the version the network applies is then not known, and neither is whether it
/// takes the keys.
pub async fn check_identity_create_keys_now<'a>(
    sdk: &Sdk,
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
) -> Result<(), IdentityCreateKeysError> {
    check_identity_create_keys_and_version_now(sdk, keys)
        .await
        .map(|_| ())
}

#[cfg(feature = "core_key_wallet")]
mod derivation {
    use dpp::dashcore::Network;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::hardened_derivation::{
        derive_seed_tree_identity_private_key, hardened_identity_key_path, p384_identity_key_path,
        SeedDerivationTree,
    };
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
    use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose};
    use dpp::key_wallet::bip32::{
        ChildIndex, DerivationPath, Error as Bip32Error, ExtendedPrivKey, ExtendedPubKey,
        KeyDerivationType,
    };
    use dpp::prelude::Identifier;
    use dpp::prelude::TimestampMillis;
    use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
    use dpp::util::ml_kem_768_ecdh_p384;
    use dpp::version::PlatformVersion;
    use dpp::ProtocolError;
    use futures::future::join_all;
    use std::cmp::Reverse;
    use std::collections::BTreeSet;
    use zeroize::Zeroizing;

    use super::{
        has_key_exchange_contract, IDENTITY_GAP_LIMIT, MASTER_KEY_ID, NEW_IDENTITY_KEYS,
        NEW_IDENTITY_MASTER_KEY_TYPE,
    };
    #[cfg(feature = "key-exchange-contract")]
    use super::{
        NEW_IDENTITY_KEY_EXCHANGE_RECIPIENT_KEY_ID, NEW_IDENTITY_KEY_EXCHANGE_SIGNING_KEY_ID,
    };
    #[cfg(feature = "key-exchange-contract")]
    use crate::platform::key_exchange::{
        key_exchange_recipient_public_key, key_exchange_signing_public_key,
    };
    use crate::platform::proto::ResponseMetadata;
    use crate::platform::types::identity::{NonUniquePublicKeyHashQuery, PublicKeyHash};
    use crate::platform::types::identity_with_keys::fetch_large_identity;
    use crate::{Error, Sdk};
    #[cfg(feature = "key-exchange-contract")]
    use dpp::identity::KeyID;

    /// How many identities holding the same hash a lookup reads, one query each. Anyone can
    /// register an identity naming a hash, in any role, so every one read counts: the limit is on
    /// the queries.
    pub(super) const HASH_ONLY_MASTER_KEY_MAX_IDENTITIES: usize = 100;

    /// The path of the sender recovery secret of the identity at `identity_index` on `network`:
    /// `m/9'/coin_type'/5'/8'/identity_index'`, every level hardened, the coin type 5 on
    /// mainnet and 1 on every other network, as DIP-9 gives it. The secret is the 32-byte
    /// private key at that path. It opens every key exchange the identity wrote, so it is as
    /// sensitive as the seed, and no public key of the path is published.
    ///
    /// key-wallet defines the path (`DerivationPath::key_exchange_sender_recovery_path`, under
    /// the identities feature's sub-feature
    /// `dip9::FEATURE_PURPOSE_IDENTITIES_SUBFEATURE_KEY_EXCHANGE_SENDER_RECOVERY`, 8): a
    /// sub-feature of its own, so the secret is no identity key and no child of one, which a
    /// wallet's export of an identity key slot would hand out. The wallet derives the secret
    /// here, and a signer that holds the mnemonic answers for this path and no other.
    /// [`Error::InvalidRequest`] for an identity index a hardened level cannot hold (2^31 or
    /// more).
    pub fn sender_recovery_path(
        network: Network,
        identity_index: u32,
    ) -> Result<DerivationPath, Error> {
        let index = ChildIndex::new(identity_index).map_err(|e| {
            Error::InvalidRequest(format!(
                "identity index {identity_index} has no sender recovery path: {e}"
            ))
        })?;
        Ok(DerivationPath::key_exchange_sender_recovery_path(
            network, index,
        ))
    }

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

    /// A hash an identity is looked up by: the hash of a MASTER key of `key_type`, a unique
    /// key, which Platform indexes an identity by.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct MasterKeyHash {
        /// The type of the MASTER key.
        pub key_type: KeyType,
        /// The hash Platform indexes the key by (`IdentityPublicKey::public_key_hash`).
        pub hash: [u8; 20],
    }

    /// An identity [`look_up_identity_index`] found at an identity index.
    #[derive(Debug, Clone)]
    pub struct IdentityFoundByMasterKey {
        /// The type of the MASTER key whose hash found the identity (the first one, when
        /// several of the hashes asked for find it).
        pub key_type: KeyType,
        /// The identity.
        pub identity: Identity,
        /// The metadata of the answer that carried it.
        pub metadata: ResponseMetadata,
    }

    /// What Platform answered when an identity index was looked up by the hashes of the MASTER
    /// keys an identity registered there may carry ([`look_up_identity_index`]).
    #[derive(Debug)]
    pub struct IdentityIndexLookup {
        /// The identities found, each once, in the order of the hashes that found them. More
        /// than one when identities were registered at the same index with MASTER keys of
        /// different types.
        pub found: Vec<IdentityFoundByMasterKey>,
        /// The hashes Platform gave no answer for, by key type, each with its error.
        pub unanswered: Vec<(KeyType, Error)>,
        /// Identities whose hash-only MASTER key the seed gives, but which hold another key the
        /// seed does not give and that can sign for them. Anyone can register an
        /// identity naming the hash of someone else's key, so such an identity is not taken for
        /// the seed's ([`look_up_seed_identity_index`]).
        pub unverified: Vec<Identifier>,
        /// Whether more identities hold a hash-only MASTER key of the seed than a lookup reads.
        /// Those it read are in `found` and `unverified`. The index is not known to be empty and,
        /// unlike one with a hash among the `unanswered`, asking again does not tell.
        pub too_many_holders: bool,
    }

    impl IdentityIndexLookup {
        /// Whether the index holds no identity: every hash was answered, and none found one.
        /// An index with a hash that went unanswered is not known to be empty, nor is one with
        /// an identity that could not be verified as the seed's or with more identities than were
        /// read.
        pub fn is_empty_index(&self) -> bool {
            self.found.is_empty()
                && self.unanswered.is_empty()
                && self.unverified.is_empty()
                && !self.too_many_holders
        }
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

    /// The keys the identity at `identity_index` of a wallet registers when it is created at
    /// `platform_version`, each with its private key: the [`NEW_IDENTITY_KEYS`], each of its own
    /// type and derived at its key id ([`derive_identity_key`]), then, where the version has the
    /// key exchange contract ([`has_key_exchange_contract`]), the key key exchanges are written
    /// to ([`derive_key_exchange_recipient_key`]) and the key that signs them
    /// ([`derive_key_exchange_signing_key`]), at
    /// [`NEW_IDENTITY_KEY_EXCHANGE_RECIPIENT_KEY_ID`] and
    /// [`NEW_IDENTITY_KEY_EXCHANGE_SIGNING_KEY_ID`]. Sign the identity create with the private
    /// keys of the keys that sign, which prove possession of each.
    ///
    /// The four keys are the post-quantum set at every version: `platform_version` only decides
    /// whether the two key exchange keys follow. A network before protocol version 16 refuses
    /// these keys, and this function has no classical fallback for it; the Rust wallet's
    /// `new_identity_keys` registers classical keys there instead.
    ///
    /// A build without the `key-exchange-contract` feature refuses a version that has the
    /// contract as [`Error::InvalidRequest`], rather than give a set without the two keys.
    pub fn derive_new_identity_keys(
        seed: &[u8; 64],
        network: Network,
        identity_index: u32,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<IdentityKeyWithPrivateKey>, Error> {
        let keys = derive_base_identity_keys(seed, network, identity_index)?;
        if !has_key_exchange_contract(platform_version) {
            return Ok(keys);
        }
        #[cfg(feature = "key-exchange-contract")]
        {
            let mut keys = keys;
            keys.push(derive_key_exchange_recipient_key(
                seed,
                network,
                identity_index,
                NEW_IDENTITY_KEY_EXCHANGE_RECIPIENT_KEY_ID,
            )?);
            keys.push(derive_key_exchange_signing_key(
                seed,
                network,
                identity_index,
                NEW_IDENTITY_KEY_EXCHANGE_SIGNING_KEY_ID,
            )?);
            Ok(keys)
        }
        #[cfg(not(feature = "key-exchange-contract"))]
        {
            drop(keys);
            Err(Error::InvalidRequest(format!(
                "a new identity at protocol version {} registers its key exchange keys, which \
                 this build cannot make: build the SDK with the key-exchange-contract feature",
                platform_version.protocol_version
            )))
        }
    }

    /// The key `key_id` of the identity at `identity_index` of a wallet that key exchanges are
    /// written to, with its private key: an `ML_KEM_768_ECDH_P384` key derived at that key id,
    /// in the role `key_exchange_recipient_public_key` gives it. It signs nothing.
    #[cfg(feature = "key-exchange-contract")]
    pub fn derive_key_exchange_recipient_key(
        seed: &[u8; 64],
        network: Network,
        identity_index: u32,
        key_id: KeyID,
    ) -> Result<IdentityKeyWithPrivateKey, Error> {
        let derived = derive_identity_key(
            seed,
            network,
            KeyType::ML_KEM_768_ECDH_P384,
            identity_index,
            key_id,
        )?;
        Ok(IdentityKeyWithPrivateKey {
            public_key: key_exchange_recipient_public_key(key_id, derived.public_key_data),
            private_key: derived.private_key,
        })
    }

    /// The key `key_id` of the identity at `identity_index` of a wallet that signs the key
    /// exchanges it writes, with its private key: an `ECDSA_P384` key derived at that key id,
    /// in the Dash P-384 tree, in the role `key_exchange_signing_public_key` gives it. Bound to the
    /// `keyExchange` type, it signs no state transition, only the exchanges, and the identity
    /// create that registers it.
    #[cfg(feature = "key-exchange-contract")]
    pub fn derive_key_exchange_signing_key(
        seed: &[u8; 64],
        network: Network,
        identity_index: u32,
        key_id: KeyID,
    ) -> Result<IdentityKeyWithPrivateKey, Error> {
        let derived =
            derive_identity_key(seed, network, KeyType::ECDSA_P384, identity_index, key_id)?;
        Ok(IdentityKeyWithPrivateKey {
            public_key: key_exchange_signing_public_key(key_id, derived.public_key_data),
            private_key: derived.private_key,
        })
    }

    /// The [`NEW_IDENTITY_KEYS`] of the identity at `identity_index`, each of its own type and
    /// derived at its key id.
    fn derive_base_identity_keys(
        seed: &[u8; 64],
        network: Network,
        identity_index: u32,
    ) -> Result<Vec<IdentityKeyWithPrivateKey>, Error> {
        NEW_IDENTITY_KEYS
            .iter()
            .zip(0..)
            .map(|(&(purpose, security_level, key_type), key_id)| {
                let derived = derive_identity_key(seed, network, key_type, identity_index, key_id)?;
                Ok(IdentityKeyWithPrivateKey {
                    public_key: IdentityPublicKeyV0 {
                        id: key_id,
                        purpose,
                        security_level,
                        contract_bounds: None,
                        key_type,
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
            NEW_IDENTITY_MASTER_KEY_TYPE,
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

    /// `data` signed with the private key of `public_key`, a key of the identity at
    /// `identity_index` of a wallet, when the wallet's seed reproduces that key and a signer
    /// signs with it: [`derive_identity_signing_keys`]'s rule, for one key. `None` for any
    /// other key (one added from elsewhere, a key type the seed does not derive or that does
    /// not sign, a key id of 2^31 or more, a disabled key), so a caller with several
    /// candidate keys goes on to its next.
    ///
    /// The signature is the one Platform checks for a key of the type, made by dpp once the
    /// derived private key is checked to be the key's
    /// (`IdentityPublicKey::sign_with_private_key`). The private key is wiped before this
    /// returns. An identity index of 2^31 or more is refused as [`Error::InvalidRequest`], and a
    /// signature that fails is the error: neither is "not held".
    ///
    /// The one place a seed-holding signer's rule for a single identity key lives: a binding
    /// resolves the seed, calls this and translates the answer.
    pub fn sign_with_seed_identity_key(
        seed: &[u8; 64],
        network: Network,
        identity_index: u32,
        public_key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<Option<Vec<u8>>, Error> {
        let Some(held) = derive_identity_signing_keys(seed, network, identity_index, [public_key])?
            .into_iter()
            .next()
        else {
            return Ok(None);
        };
        Ok(Some(
            held.public_key
                .sign_with_private_key(held.private_key.as_slice(), data, network)?
                .to_vec(),
        ))
    }

    /// What [`decapsulate_with_seed_identity_key`] gives for a ciphertext.
    pub enum SeedIdentityKeyDecapsulation {
        /// The secret the ciphertext carries for the key.
        Secret(Zeroizing<[u8; ml_kem_768_ecdh_p384::SHARED_SECRET_SIZE]>),
        /// The seed does not derive the key: it is not an `ML_KEM_768_ECDH_P384` key, its key
        /// id is 2^31 or more, or the identity registered it from another source. Not a fault
        /// of the ciphertext.
        NotHeld,
        /// The ciphertext is not one, which no key changes.
        InvalidCiphertext,
    }

    // The secret is not printed
    impl std::fmt::Debug for SeedIdentityKeyDecapsulation {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(match self {
                Self::Secret(_) => "Secret(..)",
                Self::NotHeld => "NotHeld",
                Self::InvalidCiphertext => "InvalidCiphertext",
            })
        }
    }

    /// `kem_ciphertext` decapsulated with the private key a wallet's seed derives for `key`, an
    /// `ML_KEM_768_ECDH_P384` key of the identity at `identity_index`: the 112-byte private key
    /// at the key's id in the hardened tree ([`derive_identity_key`]), checked to be `key`'s
    /// (its public key data is the registered data, the rule
    /// [`derive_identity_signing_keys`] holds keys to) before anything is decapsulated, since a
    /// ciphertext made for another key decapsulates too, to a secret nobody holds.
    ///
    /// [`SeedIdentityKeyDecapsulation::NotHeld`] for a key the seed does not derive, and
    /// [`SeedIdentityKeyDecapsulation::InvalidCiphertext`] for a ciphertext that is not one.
    /// An identity index of 2^31 or more is refused as [`Error::InvalidRequest`]. The private
    /// key is wiped before this returns.
    pub fn decapsulate_with_seed_identity_key(
        seed: &[u8; 64],
        network: Network,
        identity_index: u32,
        key: &IdentityPublicKey,
        kem_ciphertext: &[u8; ml_kem_768_ecdh_p384::CIPHERTEXT_SIZE],
    ) -> Result<SeedIdentityKeyDecapsulation, Error> {
        identity_key_path(
            network,
            KeyType::ML_KEM_768_ECDH_P384,
            identity_index,
            MASTER_KEY_ID,
        )?;
        if key.key_type() != KeyType::ML_KEM_768_ECDH_P384
            || identity_key_path(network, key.key_type(), identity_index, key.id()).is_err()
        {
            return Ok(SeedIdentityKeyDecapsulation::NotHeld);
        }
        let derived = derive_identity_key(seed, network, key.key_type(), identity_index, key.id())?;
        if derived.public_key_data != key.data().as_slice() {
            return Ok(SeedIdentityKeyDecapsulation::NotHeld);
        }
        let private_key: &[u8; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE] =
            derived.private_key.as_slice().try_into().map_err(|_| {
                Error::Protocol(ProtocolError::Generic(format!(
                    "an ML_KEM_768_ECDH_P384 private key is {} bytes, not {}",
                    ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE,
                    derived.private_key.len()
                )))
            })?;
        Ok(
            match ml_kem_768_ecdh_p384::decapsulate(kem_ciphertext, private_key) {
                Ok(secret) => SeedIdentityKeyDecapsulation::Secret(secret),
                Err(_) => SeedIdentityKeyDecapsulation::InvalidCiphertext,
            },
        )
    }

    /// Whether a seed alone derives the keys of `key_type` and Platform finds the one identity
    /// that holds such a key by the key's hash.
    fn is_found_by_a_seed(key_type: KeyType) -> bool {
        key_type.seed_derivation_tree().is_some() && key_type.is_unique_key_type()
    }

    /// The key types of the MASTER keys an identity a wallet's seed registered is looked up
    /// by, in the order they are asked for and found in:
    ///
    /// 1. [`NEW_IDENTITY_MASTER_KEY_TYPE`], which a new identity registers.
    /// 2. `ECDSA_SECP256K1`: the key of DIP-9's BIP32 path, which every identity a wallet
    ///    registered before protocol version 16 carries, and which Platform still takes as a
    ///    MASTER key for now. It is named here so that it stays looked up, in this place, once
    ///    a later protocol version stops taking new ones and the rule below no longer gives
    ///    it.
    /// 3. Every other key type the seed alone derives (`KeyType::seed_derivation_tree`), whose
    ///    keys are unique, so that Platform indexes the identity by the key's hash
    ///    (`KeyType::is_unique_key_type`), and which Platform at the latest protocol version
    ///    this build knows takes as a lasting AUTHENTICATION key at MASTER
    ///    (`IdentityPublicKeyInCreation::key_type_may_be_added`, with no expiry), in dpp's
    ///    order. The rule is dpp's, so a key type dpp adds is looked up without a change here.
    ///
    /// Left out by that rule: every type Platform takes no new MASTER key of from protocol
    /// version 16 (`ML_DSA_65`, `ML_DSA_65_HASH256`, `ML_DSA_44`, `ECDSA_P384`). An identity a
    /// development network registered with one keeps working, and is not looked up by it. A
    /// wallet that holds such an identity still proves its index ([`master_key_types_of`]).
    pub fn master_key_types() -> Result<Vec<KeyType>, Error> {
        let platform_version = PlatformVersion::latest();
        let (purpose, security_level, _) = NEW_IDENTITY_KEYS[MASTER_KEY_ID as usize];
        let mut key_types = vec![NEW_IDENTITY_MASTER_KEY_TYPE, KeyType::ECDSA_SECP256K1];
        for key_type in KeyType::all_key_types() {
            if !key_types.contains(&key_type)
                && is_found_by_a_seed(key_type)
                && IdentityPublicKeyInCreation::key_type_may_be_added(
                    key_type,
                    purpose,
                    security_level,
                    false,
                    platform_version,
                )?
            {
                key_types.push(key_type);
            }
        }
        Ok(key_types)
    }

    /// The secp256k1 key of DIP-9's BIP32 path at `key_index` of `identity_index`
    /// (`m/9'/coin_type'/5'/0'/0'/identity_index'/key_index'`, key-wallet's
    /// `DerivationPath::identity_authentication_path`). An index of 2^31 or more is refused as
    /// [`Error::InvalidRequest`]. The private key wipes itself when dropped.
    fn bip32_identity_key(
        seed: &[u8; 64],
        network: Network,
        identity_index: u32,
        key_index: u32,
    ) -> Result<ExtendedPrivKey, Error> {
        let invalid = |error: Bip32Error| {
            Error::InvalidRequest(format!(
                "the secp256k1 key {key_index} at identity index {identity_index} cannot be \
                 derived: {error}"
            ))
        };
        let path = DerivationPath::identity_authentication_path(
            network,
            KeyDerivationType::ECDSA,
            ChildIndex::new(identity_index).map_err(invalid)?,
            ChildIndex::new(key_index).map_err(invalid)?,
        );
        ExtendedPrivKey::new_master(network, seed)
            .and_then(|master| master.derive_priv(&path))
            .map_err(invalid)
    }

    /// The data of the secp256k1 MASTER key of DIP-9's BIP32 path at `identity_index`
    /// ([`bip32_identity_key`]): the compressed public key.
    fn bip32_master_public_key_data(
        seed: &[u8; 64],
        network: Network,
        identity_index: u32,
    ) -> Result<Vec<u8>, Error> {
        let derived = bip32_identity_key(seed, network, identity_index, MASTER_KEY_ID)?;
        Ok(ExtendedPubKey::from_priv(&derived)
            .public_key
            .to_compressed()
            .to_vec())
    }

    /// The MASTER key an identity registered at an identity index carries when its key is of
    /// `key_type` and has the data `public_key_data`.
    fn master_key(key_type: KeyType, public_key_data: Vec<u8>) -> IdentityPublicKey {
        let (purpose, security_level, _) = NEW_IDENTITY_KEYS[MASTER_KEY_ID as usize];
        IdentityPublicKeyV0 {
            id: MASTER_KEY_ID,
            purpose,
            security_level,
            contract_bounds: None,
            key_type,
            read_only: false,
            data: public_key_data.into(),
            disabled_at: None,
        }
        .into()
    }

    /// The hash an identity is found by when the seed registered it at `identity_index` with a
    /// MASTER key of `key_type`: the hash of the key of that type at [`MASTER_KEY_ID`]. An
    /// `ECDSA_SECP256K1` key is the one of DIP-9's BIP32 path; a key of another type is the
    /// one of the seed's trees ([`derive_identity_key`], which refuses a key type the seed
    /// alone does not derive).
    pub fn master_key_hash_of_type(
        seed: &[u8; 64],
        network: Network,
        key_type: KeyType,
        identity_index: u32,
    ) -> Result<[u8; 20], Error> {
        let public_key_data = match key_type {
            KeyType::ECDSA_SECP256K1 => {
                bip32_master_public_key_data(seed, network, identity_index)?
            }
            _ => {
                derive_identity_key(seed, network, key_type, identity_index, MASTER_KEY_ID)?
                    .public_key_data
            }
        };
        Ok(master_key(key_type, public_key_data).public_key_hash()?)
    }

    /// The hash an identity is found by when the seed registered it at `identity_index` the
    /// way [`derive_new_identity_keys`] does: the hash of its MASTER key ([`MASTER_KEY_ID`],
    /// of [`NEW_IDENTITY_MASTER_KEY_TYPE`]).
    pub fn master_key_hash(
        seed: &[u8; 64],
        network: Network,
        identity_index: u32,
    ) -> Result<[u8; 20], Error> {
        master_key_hash_of_type(seed, network, NEW_IDENTITY_MASTER_KEY_TYPE, identity_index)
    }

    /// The hashes an identity the seed registered at `identity_index` is looked up by: one for
    /// each of the [`master_key_types`], in their order ([`master_key_hash_of_type`]).
    ///
    /// Each hash costs a key pair of its type. An `SLH_DSA_SHA2_128S` key pair is by far the
    /// slowest of them: about ten milliseconds in an optimized build on a desktop, against
    /// one or two for each of the others, and more on a phone or in a browser.
    pub fn master_key_hashes(
        seed: &[u8; 64],
        network: Network,
        identity_index: u32,
    ) -> Result<Vec<MasterKeyHash>, Error> {
        master_key_types()?
            .into_iter()
            .map(|key_type| {
                master_key_hash_of_type(seed, network, key_type, identity_index)
                    .map(|hash| MasterKeyHash { key_type, hash })
            })
            .collect()
    }

    /// The hash-only MASTER keys an identity registered at `identity_index` may carry instead of
    /// one of the [`master_key_hashes`]:
    ///
    /// - `ECDSA_HASH160`, the hash of the secp256k1 key of DIP-9's BIP32 path, which older versions
    ///   of Dash Evo Tool registered;
    /// - `ML_DSA_65_ECDSA_P384_HASH256`, the hashed form of the key a new identity registers, which
    ///   Platform takes as a MASTER key from protocol version 16.
    ///
    /// Several identities may hold the same hash-only key (`KeyType::is_unique_key_type` is
    /// false), and holding one does not prove whose the identity is.
    ///
    /// Not looked up: `ML_DSA_65_HASH256` and a secp256k1 key registered in its uncompressed form,
    /// which no known client registers as a MASTER key.
    pub fn hash_only_master_key_hashes(
        seed: &[u8; 64],
        network: Network,
        identity_index: u32,
    ) -> Result<Vec<MasterKeyHash>, Error> {
        let hashed_composite = KeyType::ML_DSA_65_ECDSA_P384_HASH256;
        Ok(vec![
            MasterKeyHash {
                key_type: KeyType::ECDSA_HASH160,
                // The hash of the compressed key is also the one the key itself is indexed by
                hash: master_key_hash_of_type(
                    seed,
                    network,
                    KeyType::ECDSA_SECP256K1,
                    identity_index,
                )?,
            },
            MasterKeyHash {
                key_type: hashed_composite,
                hash: master_key_hash_of_type(seed, network, hashed_composite, identity_index)?,
            },
        ])
    }

    /// The key types a seed can prove the index of `identity` by, so that a proof makes only
    /// the key pairs of those types ([`master_key_hash_of_type`]): those the identity carries as
    /// an AUTHENTICATION key at MASTER, the [`master_key_types`] first and in their order, then
    /// any other type whose keys are unique and which the seed alone derives. The identity is
    /// known here and only its own keys are derived, so a MASTER key registered before Platform
    /// stopped taking new ones of its type still proves the index. A type the identity holds
    /// only in another role, and a hash-only key, is left out, so an identity with no such key
    /// gives none.
    pub fn master_key_types_of(identity: &Identity) -> Result<Vec<KeyType>, Error> {
        let (purpose, security_level, _) = NEW_IDENTITY_KEYS[MASTER_KEY_ID as usize];
        let mut key_types = master_key_types()?;
        for key_type in KeyType::all_key_types() {
            if !key_types.contains(&key_type) && is_found_by_a_seed(key_type) {
                key_types.push(key_type);
            }
        }
        key_types.retain(|&key_type| {
            identity.public_keys().values().any(|key| {
                key.key_type() == key_type
                    && key.purpose() == purpose
                    && key.security_level() == security_level
            })
        });
        Ok(key_types)
    }

    /// Whether `identity` carries the MASTER key `asked` is the hash of: an AUTHENTICATION
    /// key at MASTER, of that type, with that hash. The proof of a lookup by a key's hash
    /// shows that the identity holds a key with the hash, not what the key is for, and an
    /// identity that holds the key in another role was not registered with it as its MASTER
    /// key. A disabled key counts: an identity that replaced its MASTER key was still
    /// registered at the index.
    ///
    /// The same check proves to a wallet that an identity it holds at an index is its own:
    /// the identity carries a MASTER key whose hash the wallet's seed derives there
    /// ([`master_key_hash_of_type`]). Only a unique key proves it
    /// (`KeyType::is_unique_key_type`): a hash-only key's data is its hash, which several
    /// identities may hold, so a key of such a type carries nothing whatever its hash.
    pub fn carries_master_key(identity: &Identity, asked: &MasterKeyHash) -> bool {
        asked.key_type.is_unique_key_type() && names_master_key(identity, asked)
    }

    /// Whether `identity` has an AUTHENTICATION key at MASTER of the type and hash `asked`,
    /// which for a hash-only key does not prove that its holder registered the identity.
    fn names_master_key(identity: &Identity, asked: &MasterKeyHash) -> bool {
        let (purpose, security_level, _) = NEW_IDENTITY_KEYS[MASTER_KEY_ID as usize];
        identity.public_keys().values().any(|key| {
            key.key_type() == asked.key_type
                && key.purpose() == purpose
                && key.security_level() == security_level
                && key.public_key_hash().ok() == Some(asked.hash)
        })
    }

    /// Looks an identity index up by `hashes`, the hashes of the MASTER keys an identity
    /// registered there may carry ([`master_key_hashes`]): one proved query for each hash, all
    /// at once.
    ///
    /// The answer is the rule every client finds identities by. The index holds the identities
    /// in `found`: those that carry the key asked for as their MASTER key. An identity that
    /// holds a key with the hash in another role is not one registered at the index, and its
    /// answer counts as "no identity". The index is empty only when every hash was answered
    /// and none found an identity ([`IdentityIndexLookup::is_empty_index`]): a hash that went
    /// unanswered may be the one the identity carries.
    pub async fn look_up_identity_index(
        sdk: &Sdk,
        hashes: &[MasterKeyHash],
    ) -> IdentityIndexLookup {
        let answers = join_all(hashes.iter().map(|asked| async move {
            (
                asked,
                fetch_large_identity(sdk, PublicKeyHash(asked.hash), None).await,
            )
        }))
        .await;
        let mut lookup = IdentityIndexLookup {
            found: Vec::new(),
            unanswered: Vec::new(),
            unverified: Vec::new(),
            too_many_holders: false,
        };
        for (asked, answer) in answers {
            match answer {
                Ok((Some(identity), metadata)) => {
                    if carries_master_key(&identity, asked)
                        && !lookup
                            .found
                            .iter()
                            .any(|found| found.identity.id() == identity.id())
                    {
                        lookup.found.push(IdentityFoundByMasterKey {
                            key_type: asked.key_type,
                            identity,
                            metadata,
                        });
                    }
                }
                Ok((None, _)) => {}
                Err(error) => lookup.unanswered.push((asked.key_type, error)),
            }
        }
        lookup
    }

    /// Looks up the identity index of a wallet whose BIP39 seed is `seed`: by the
    /// [`master_key_hashes`] first ([`look_up_identity_index`]), and only when all of them are
    /// answered and none finds an identity, by the [`hash_only_master_key_hashes`].
    ///
    /// An identity found by a hash-only MASTER key counts as the seed's only when the seed gives
    /// every key that can sign for it ([`IdentityIndexLookup::unverified`] has
    /// the others). Of several found that way, the one with the most credits comes first, since a
    /// wallet that holds one identity at an index takes the first and anyone can register one
    /// more. For the same reason none is taken while one of the hash-only keys went unanswered: the
    /// identity that comes first may be one that key finds. Those found by the
    /// [`master_key_hashes`], which only the seed's holder can register, stay in the order of the
    /// key types.
    pub async fn look_up_seed_identity_index(
        sdk: &Sdk,
        seed: &[u8; 64],
        network: Network,
        identity_index: u32,
    ) -> Result<IdentityIndexLookup, Error> {
        let hashes = master_key_hashes(seed, network, identity_index)?;
        let lookup = look_up_identity_index(sdk, &hashes).await;
        if !lookup.is_empty_index() {
            return Ok(lookup);
        }
        let hash_only = hash_only_master_key_hashes(seed, network, identity_index)?;
        let mut lookup = IdentityIndexLookup {
            found: Vec::new(),
            unanswered: Vec::new(),
            unverified: Vec::new(),
            too_many_holders: false,
        };
        let answers = join_all(
            hash_only
                .iter()
                .map(|asked| identities_naming_master_key(sdk, asked)),
        )
        .await;
        for (asked, (holders, error)) in hash_only.iter().zip(answers) {
            if holders.go_on {
                lookup.too_many_holders = true;
                tracing::warn!(
                    identity_index,
                    key_type = %asked.key_type,
                    read = HASH_ONLY_MASTER_KEY_MAX_IDENTITIES + 1,
                    "more identities hold a key of the seed than a lookup reads"
                );
            }
            for (identity, metadata) in holders.identities {
                if gives_every_signing_key(
                    seed,
                    network,
                    identity_index,
                    &identity,
                    metadata.time_ms,
                ) {
                    lookup.found.push(IdentityFoundByMasterKey {
                        key_type: asked.key_type,
                        identity,
                        metadata,
                    });
                } else if !lookup.unverified.contains(&identity.id()) {
                    lookup.unverified.push(identity.id());
                }
            }
            lookup
                .unanswered
                .extend(error.map(|error| (asked.key_type, error)));
        }
        if !lookup.unanswered.is_empty() {
            lookup.found.clear();
        }
        lookup
            .found
            .sort_by_key(|found| Reverse(found.identity.balance()));
        let mut seen = BTreeSet::new();
        lookup
            .found
            .retain(|found| seen.insert(found.identity.id()));
        Ok(lookup)
    }

    /// The identities read that name a hash-only key as their MASTER key.
    #[derive(Default)]
    struct HashOnlyHolders {
        identities: Vec<(Identity, ResponseMetadata)>,
        /// Whether there are more holders than a lookup reads.
        go_on: bool,
    }

    /// The identities that name the hash-only key `asked` as their MASTER key, read one proved
    /// query after the other, and the error that ended the reading early, if one did.
    async fn identities_naming_master_key(
        sdk: &Sdk,
        asked: &MasterKeyHash,
    ) -> (HashOnlyHolders, Option<Error>) {
        let mut holders = HashOnlyHolders::default();
        let mut after = None;
        // One query more than the identities read: it tells the last one from a list that goes on
        for _ in 0..=HASH_ONLY_MASTER_KEY_MAX_IDENTITIES {
            let query = NonUniquePublicKeyHashQuery {
                key_hash: asked.hash,
                after,
            };
            // Anyone can register an identity with the hash: one of many keys must not hide the
            // others
            match fetch_large_identity(sdk, query, None).await {
                Ok((Some(identity), metadata)) => {
                    after = Some(identity.id().to_buffer());
                    if names_master_key(&identity, asked) {
                        holders.identities.push((identity, metadata));
                    }
                }
                Ok((None, _)) => return (holders, None),
                // Which of several holders comes first is known only once all are read
                Err(error) => return (HashOnlyHolders::default(), Some(error)),
            }
        }
        // Reading again would not end either, so those read are kept: dropping them would let
        // anyone hide an identity for good by registering more with its hash
        holders.go_on = true;
        (holders, None)
    }

    /// Whether the seed gives, at `identity_index`, every key of `identity` that can sign for it
    /// at `now_ms`, the time of the block that proves it. A budget or contract bounds do not excuse
    /// a key: its holder chose them, and can spend what the wallet adds to the identity by buying
    /// from a contract of their own. Nor does `read_only`, which Platform does not enforce. Only a
    /// disabled or expired key and one that encrypts or decrypts are left out. No
    /// foreign key can come back later, or be added: that takes a MASTER or CRITICAL key, and the
    /// seed gives them all.
    pub(super) fn gives_every_signing_key(
        seed: &[u8; 64],
        network: Network,
        identity_index: u32,
        identity: &Identity,
        now_ms: TimestampMillis,
    ) -> bool {
        identity
            .public_keys()
            .values()
            .filter(|key| {
                key.disabled_at().is_none()
                    && !key.is_expired_at(now_ms)
                    && !matches!(key.purpose(), Purpose::ENCRYPTION | Purpose::DECRYPTION)
            })
            .all(|key| gives_identity_key(seed, network, identity_index, key))
    }

    /// Whether `key` is the one the seed gives at its id of `identity_index`: on DIP-9's BIP32
    /// path for a secp256k1 key or its hash, in the seed's trees for the types they derive.
    fn gives_identity_key(
        seed: &[u8; 64],
        network: Network,
        identity_index: u32,
        key: &IdentityPublicKey,
    ) -> bool {
        let private_key = match key.key_type() {
            KeyType::ECDSA_SECP256K1 | KeyType::ECDSA_HASH160 => {
                bip32_identity_key(seed, network, identity_index, key.id())
                    .map(|derived| Zeroizing::new(derived.private_key.to_bytes().to_vec()))
            }
            key_type => derive_identity_key(seed, network, key_type, identity_index, key.id())
                .map(|derived| derived.private_key),
        };
        // A key type or id the seed derives no key for: the key is from elsewhere.
        let Ok(private_key) = private_key else {
            return false;
        };
        key.validate_private_key_slice(&private_key, network)
            .unwrap_or_else(|error| {
                tracing::warn!(
                    key_id = key.id(),
                    key_type = %key.key_type(),
                    %error,
                    "could not compare an identity key with the seed's"
                );
                false
            })
    }

    /// The identities a wallet's seed registered, found by the hash of their MASTER key, a
    /// unique key Platform indexes, from identity index `start_index` on, in index order. An
    /// index is looked up by the MASTER key of each type an identity may carry there
    /// ([`master_key_types`], [`look_up_seed_identity_index`]), so an identity registered with
    /// [`derive_new_identity_keys`] is found, and so are one registered with a MASTER key of
    /// the other post-quantum type Platform takes and one a wallet registered before protocol
    /// version 16 with the secp256k1 key of DIP-9's BIP32 path. The search stops after `gap_limit` indices in a
    /// row hold no identity ([`IDENTITY_GAP_LIMIT`] when `None`); a gap limit of 0 is refused.
    ///
    /// An index holds one identity when a wallet registered it. Identities registered at the
    /// same index with MASTER keys of different types are all returned, under that index, in
    /// the order of [`master_key_types`].
    ///
    /// Finding an identity is not having its keys. [`derive_identity_signing_keys`] gives the
    /// keys of the seed's own trees; for an identity registered with the BIP32 secp256k1 keys
    /// it gives none, and the wallet that derives those keys signs for it. Such an identity
    /// is returned so that its index is known to be used: a search that took it for empty
    /// would stop short of the identities after it, and a registration would reuse it.
    ///
    /// An index at which only an identity was found that could not be verified as the seed's
    /// ([`IdentityIndexLookup::unverified`]) counts as used, and that identity is not returned.
    ///
    /// Each index costs the key pairs of [`master_key_hashes`] and one proved query for each
    /// of them, sent together, and an index where these find nothing at least one more for the
    /// [`hash_only_master_key_hashes`]. The search looks up every index from `start_index` to the end
    /// of the first run of `gap_limit` empty indices, the empty indices between identities
    /// included. A caller that wants shorter calls passes a small gap limit and goes on from
    /// the index after the last identity found. A query that fails ends the search with its
    /// error. An index whose hash-only key more identities hold than a lookup reads
    /// ([`IdentityIndexLookup::too_many_holders`]) counts as used and does not end it.
    ///
    /// Proofs authenticate the answers, not the questions: the nodes answering learn the
    /// hashes of the master keys asked for, the empty indices at the end included, so they can
    /// link the identities found in one search, and recognise an identity registered later at
    /// an index they were asked about. An app that needs its identities kept apart asks a node
    /// it trusts with that.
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
            let lookup =
                look_up_seed_identity_index(sdk, seed, sdk.network, identity_index).await?;
            let is_empty_index = lookup.is_empty_index();
            if let Some((_, error)) = lookup.unanswered.into_iter().next() {
                return Err(error);
            }
            for identity_id in &lookup.unverified {
                tracing::warn!(
                    identity_index,
                    %identity_id,
                    "an identity names the seed's master key but holds keys the seed does not give"
                );
            }
            if is_empty_index {
                empty_in_a_row += 1;
            } else {
                empty_in_a_row = 0;
                found.extend(lookup.found.into_iter().map(|at_index| FoundIdentity {
                    identity_index,
                    identity: at_index.identity,
                }));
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
    use dpp::consensus::basic::BasicError;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{KeyType, Purpose, SecurityLevel};
    use dpp::util::{ml_dsa_65, slh_dsa_sha2_128s};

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

    /// A master key of a type Platform takes from protocol version 16.
    fn slh_dsa_master() -> IdentityPublicKey {
        key(
            0,
            KeyType::SLH_DSA_SHA2_128S,
            SecurityLevel::MASTER,
            slh_dsa_sha2_128s::public_key_from_seed(&[3; 32]),
        )
    }

    /// A secp256k1 master key passes at protocol version 15 and still at 16. An ECDSA_HASH160
    /// master key passes at 15 and is refused from 16. At 16 an SLH_DSA_SHA2_128S master key
    /// passes and an ML_DSA_65 one is refused.
    #[test]
    fn should_take_a_secp256k1_master_key_and_refuse_a_hash160_one_from_protocol_version_16() {
        let secp256k1 = key(
            0,
            KeyType::ECDSA_SECP256K1,
            SecurityLevel::MASTER,
            vec![2; 33],
        );
        assert!(check_identity_create_keys(15, [&secp256k1]).is_ok());
        assert!(check_identity_create_keys(16, [&secp256k1]).is_ok());

        let hash160 = key(
            0,
            KeyType::ECDSA_HASH160,
            SecurityLevel::MASTER,
            vec![2; 20],
        );
        assert!(check_identity_create_keys(15, [&hash160]).is_ok());
        let refused = check_identity_create_keys(16, [&hash160]);
        assert!(
            matches!(
                &refused,
                Err(IdentityCreateKeysError::Refused { network: 16, error }) if matches!(
                    **error,
                    ConsensusError::BasicError(
                        BasicError::ClassicalIdentityPublicKeyNotAllowedError(_)
                    )
                )
            ),
            "{refused:?}"
        );

        assert!(check_identity_create_keys(16, [&slh_dsa_master()]).is_ok());
        let ml_dsa_65 = key(
            0,
            KeyType::ML_DSA_65,
            SecurityLevel::MASTER,
            ml_dsa_65::public_key_from_seed(&[3; 32]),
        );
        let refused = check_identity_create_keys(16, [&ml_dsa_65]);
        assert!(
            matches!(
                &refused,
                Err(IdentityCreateKeysError::Refused { network: 16, error }) if matches!(
                    **error,
                    ConsensusError::BasicError(
                        BasicError::IdentityPublicKeyTypeNotAllowedForMasterError(_)
                    )
                )
            ),
            "{refused:?}"
        );
    }

    /// A new identity would register a disabled key as an enabled one, so its keys are refused
    /// before anything is funded.
    #[test]
    fn should_refuse_a_disabled_key() {
        let master = slh_dsa_master();
        let mut disabled = key(
            1,
            KeyType::ML_DSA_65,
            SecurityLevel::HIGH,
            ml_dsa_65::public_key_from_seed(&[4; 32]),
        );
        assert!(check_identity_create_keys(16, [&master, &disabled]).is_ok());

        disabled.set_disabled_at(1);
        let refused = check_identity_create_keys(16, [&master, &disabled]);
        assert!(
            matches!(
                refused,
                Err(IdentityCreateKeysError::DisabledKey { key_id: 1 })
            ),
            "{refused:?}"
        );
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
        let hash160 = key(
            0,
            KeyType::ECDSA_HASH160,
            SecurityLevel::MASTER,
            vec![2; 20],
        );
        let Err(IdentityCreateKeysError::Refused { network: 16, error }) =
            check_identity_create_keys(16, [&hash160])
        else {
            panic!("expected a refusal at 16");
        };
        assert_eq!(ErrorWithCode::code(&*error), 10541);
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

    // A new identity's keys include its key exchange keys at the latest version, which a build
    // without the key exchange contract refuses to make (`no_key_exchange_contract` below)
    #[cfg(all(feature = "core_key_wallet", feature = "key-exchange-contract"))]
    mod derivation {
        use super::super::*;
        use crate::platform::key_exchange::{
            key_exchange_recipient_public_key, key_exchange_signing_public_key,
        };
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

        /// The seed's `ML_KEM_768_ECDH_P384` key opens what was encapsulated to it. A key the
        /// seed does not derive there (registered at another key id, of another type, at a key
        /// id of 2^31, or of an identity at another index) is not held; a ciphertext that is not
        /// one is said to be; an identity index of 2^31 is refused.
        #[test]
        fn should_decapsulate_only_with_a_key_the_seed_derives() {
            use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
            use dpp::identity::{IdentityPublicKey, KeyID, Purpose};
            use dpp::util::ml_kem_768_ecdh_p384;

            use crate::Error as SdkError;

            let network = Network::Testnet;
            let derived =
                derive_identity_key(&seed(), network, KeyType::ML_KEM_768_ECDH_P384, 2, 4)
                    .expect("derives");
            let key = |key_type: KeyType, id: KeyID| -> IdentityPublicKey {
                IdentityPublicKeyV0 {
                    id,
                    key_type,
                    purpose: Purpose::DECRYPTION,
                    security_level: SecurityLevel::MEDIUM,
                    contract_bounds: None,
                    read_only: false,
                    data: derived.public_key_data.clone().into(),
                    disabled_at: None,
                }
                .into()
            };
            let registered = key(KeyType::ML_KEM_768_ECDH_P384, 4);
            let (ciphertext, secret) = ml_kem_768_ecdh_p384::encapsulate_deterministic(
                &derived.public_key_data,
                &[7; ml_kem_768_ecdh_p384::ENCAPSULATION_RANDOMNESS_SIZE],
            )
            .expect("encapsulates");
            let ciphertext: [u8; ml_kem_768_ecdh_p384::CIPHERTEXT_SIZE] =
                ciphertext.try_into().expect("a ciphertext");

            match decapsulate_with_seed_identity_key(&seed(), network, 2, &registered, &ciphertext)
                .expect("answered")
            {
                SeedIdentityKeyDecapsulation::Secret(opened) => assert_eq!(*opened, *secret),
                other => panic!("the seed's key opens it: {other:?}"),
            }
            for (identity_index, not_held) in [
                (2, key(KeyType::ML_KEM_768_ECDH_P384, 5)),
                (2, key(KeyType::ML_DSA_65, 4)),
                (2, key(KeyType::ML_KEM_768_ECDH_P384, 1 << 31)),
                (3, registered.clone()),
            ] {
                assert!(
                    matches!(
                        decapsulate_with_seed_identity_key(
                            &seed(),
                            network,
                            identity_index,
                            &not_held,
                            &ciphertext
                        ),
                        Ok(SeedIdentityKeyDecapsulation::NotHeld)
                    ),
                    "{:?} key {} of identity {identity_index}",
                    not_held.key_type(),
                    not_held.id()
                );
            }
            assert!(matches!(
                decapsulate_with_seed_identity_key(
                    &seed(),
                    network,
                    2,
                    &registered,
                    &[0xFF; ml_kem_768_ecdh_p384::CIPHERTEXT_SIZE]
                ),
                Ok(SeedIdentityKeyDecapsulation::InvalidCiphertext)
            ));
            assert!(matches!(
                decapsulate_with_seed_identity_key(
                    &seed(),
                    network,
                    1 << 31,
                    &registered,
                    &ciphertext
                ),
                Err(SdkError::InvalidRequest(_))
            ));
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
        /// the decryption keys, which no private key signs for, though the seed reproduces
        /// them: the new identity's key exchange recipient key and an ML_KEM_768 key.
        #[test]
        fn should_leave_an_encryption_key_out_of_the_signing_keys() {
            let keys =
                derive_new_identity_keys(&seed(), Network::Testnet, 0, PlatformVersion::latest())
                    .expect("derives");
            let mut public_keys: Vec<IdentityPublicKey> =
                keys.iter().map(|key| key.public_key.clone()).collect();
            let ml_kem = derive_identity_key(&seed(), Network::Testnet, KeyType::ML_KEM_768, 0, 6)
                .expect("derives");
            let mut encryption = public_keys[1].clone();
            encryption.set_id(6);
            encryption.set_key_type(KeyType::ML_KEM_768);
            encryption.set_data(ml_kem.public_key_data.into());
            public_keys.push(encryption);
            let signing = derive_identity_signing_keys(&seed(), Network::Testnet, 0, &public_keys)
                .expect("derives");
            assert_eq!(
                signing
                    .iter()
                    .map(|key| key.public_key.clone())
                    .collect::<Vec<_>>(),
                [&public_keys[..4], &public_keys[5..6]].concat(),
                "the new identity's signing keys, the composite MASTER key and the key exchange \
                 signing key among them"
            );
        }

        #[test]
        fn should_refuse_a_key_type_the_hardened_tree_does_not_derive() {
            assert!(
                derive_identity_key(&seed(), Network::Testnet, KeyType::ECDSA_SECP256K1, 0, 0)
                    .is_err()
            );
        }

        /// The sender recovery secrets take the identities feature's sub-feature 8, which
        /// key-wallet gives nothing (its identities sub-features are 0 to 7), at the identity's
        /// index under it, every level hardened.
        #[test]
        fn should_put_the_sender_recovery_path_at_the_identities_sub_feature_8() {
            use dpp::key_wallet::dip9::{
                FEATURE_PURPOSE_ASSET_LOCK_SUBFEATURE_ADDRESS_TOPUP,
                FEATURE_PURPOSE_ASSET_LOCK_SUBFEATURE_SHIELDED_ADDRESS_TOPUP,
                FEATURE_PURPOSE_IDENTITIES_SUBFEATURE_APPLICATION_ENCRYPTION,
                FEATURE_PURPOSE_IDENTITIES_SUBFEATURE_APPLICATION_SESSION_AUTHENTICATION,
                FEATURE_PURPOSE_IDENTITIES_SUBFEATURE_AUTHENTICATION,
                FEATURE_PURPOSE_IDENTITIES_SUBFEATURE_INVITATIONS,
                FEATURE_PURPOSE_IDENTITIES_SUBFEATURE_KEY_EXCHANGE_SENDER_RECOVERY,
                FEATURE_PURPOSE_IDENTITIES_SUBFEATURE_REGISTRATION,
                FEATURE_PURPOSE_IDENTITIES_SUBFEATURE_TOPUP,
            };
            assert_eq!(
                FEATURE_PURPOSE_IDENTITIES_SUBFEATURE_KEY_EXCHANGE_SENDER_RECOVERY,
                8
            );
            let taken = [
                FEATURE_PURPOSE_IDENTITIES_SUBFEATURE_AUTHENTICATION,
                FEATURE_PURPOSE_IDENTITIES_SUBFEATURE_REGISTRATION,
                FEATURE_PURPOSE_IDENTITIES_SUBFEATURE_TOPUP,
                FEATURE_PURPOSE_IDENTITIES_SUBFEATURE_INVITATIONS,
                FEATURE_PURPOSE_ASSET_LOCK_SUBFEATURE_ADDRESS_TOPUP,
                FEATURE_PURPOSE_ASSET_LOCK_SUBFEATURE_SHIELDED_ADDRESS_TOPUP,
                FEATURE_PURPOSE_IDENTITIES_SUBFEATURE_APPLICATION_SESSION_AUTHENTICATION,
                FEATURE_PURPOSE_IDENTITIES_SUBFEATURE_APPLICATION_ENCRYPTION,
            ];
            assert_eq!(taken, [0, 1, 2, 3, 4, 5, 6, 7]);
            assert!(!taken
                .contains(&FEATURE_PURPOSE_IDENTITIES_SUBFEATURE_KEY_EXCHANGE_SENDER_RECOVERY));
            assert_eq!(
                sender_recovery_path(Network::Testnet, 2)
                    .expect("a path")
                    .to_string(),
                "m/9'/1'/5'/8'/2'"
            );
            assert_eq!(
                sender_recovery_path(Network::Mainnet, 2)
                    .expect("a path")
                    .to_string(),
                "m/9'/5'/5'/8'/2'"
            );
        }

        /// At a version with the key exchange contract, a new identity registers six keys, the
        /// key id being the key's index, each of its own type: an ML_DSA_65_ECDSA_P384 MASTER
        /// key, an ML_DSA_44 HIGH key, two ML_DSA_65 keys, then its two key exchange keys in the
        /// roles the key exchange module gives them. Platform at the latest protocol version
        /// takes them.
        #[test]
        fn should_derive_new_identity_keys_platform_takes() {
            let platform_version = PlatformVersion::latest();
            assert!(has_key_exchange_contract(platform_version));
            let keys = derive_new_identity_keys(&seed(), Network::Testnet, 1, platform_version)
                .expect("derives");
            assert_eq!(keys.len(), 6);
            assert_eq!(
                keys.iter()
                    .map(|key| key.public_key.key_type())
                    .collect::<Vec<_>>(),
                vec![
                    KeyType::ML_DSA_65_ECDSA_P384,
                    KeyType::ML_DSA_44,
                    KeyType::ML_DSA_65,
                    KeyType::ML_DSA_65,
                    KeyType::ML_KEM_768_ECDH_P384,
                    KeyType::ECDSA_P384,
                ]
            );
            let recipient = derive_identity_key(
                &seed(),
                Network::Testnet,
                KeyType::ML_KEM_768_ECDH_P384,
                1,
                NEW_IDENTITY_KEY_EXCHANGE_RECIPIENT_KEY_ID,
            )
            .expect("derives");
            let signing = derive_identity_key(
                &seed(),
                Network::Testnet,
                KeyType::ECDSA_P384,
                1,
                NEW_IDENTITY_KEY_EXCHANGE_SIGNING_KEY_ID,
            )
            .expect("derives");
            assert_eq!(
                keys[4].public_key,
                key_exchange_recipient_public_key(
                    NEW_IDENTITY_KEY_EXCHANGE_RECIPIENT_KEY_ID,
                    recipient.public_key_data,
                )
            );
            assert_eq!(keys[4].private_key, recipient.private_key);
            assert_eq!(
                keys[5].public_key,
                key_exchange_signing_public_key(
                    NEW_IDENTITY_KEY_EXCHANGE_SIGNING_KEY_ID,
                    signing.public_key_data,
                )
            );
            assert_eq!(keys[5].private_key, signing.private_key);
            for (key, (&(purpose, security_level, key_type), key_id)) in
                keys.iter().zip(NEW_IDENTITY_KEYS.iter().zip(0u32..))
            {
                assert_eq!(key.public_key.id(), key_id);
                assert_eq!(key.public_key.purpose(), purpose);
                assert_eq!(key.public_key.security_level(), security_level);
                assert_eq!(key.public_key.key_type(), key_type);
                let derived = derive_identity_key(&seed(), Network::Testnet, key_type, 1, key_id)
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

        /// At a version without the key exchange contract, a new identity's keys are the four
        /// it registered before, with no key exchange key.
        #[test]
        fn should_derive_the_four_keys_where_the_network_has_no_key_exchanges() {
            let platform_version = PlatformVersion::get(15).expect("protocol version 15");
            assert!(!has_key_exchange_contract(platform_version));
            let keys = derive_new_identity_keys(&seed(), Network::Testnet, 1, platform_version)
                .expect("derives");
            assert_eq!(
                keys.iter()
                    .map(|key| key.public_key.clone())
                    .collect::<Vec<_>>(),
                derive_new_identity_keys(&seed(), Network::Testnet, 1, PlatformVersion::latest())
                    .expect("derives")
                    .into_iter()
                    .take(NEW_IDENTITY_KEYS.len())
                    .map(|key| key.public_key)
                    .collect::<Vec<_>>()
            );
        }

        /// The seed reproduces the signing keys it registered (all but the key exchange
        /// recipient key, which signs nothing), and not a key of another identity index or a
        /// key it did not derive.
        #[test]
        fn should_reproduce_only_the_keys_the_seed_derived_at_the_identity_index() {
            let keys =
                derive_new_identity_keys(&seed(), Network::Testnet, 0, PlatformVersion::latest())
                    .expect("derives");
            let public_keys: Vec<IdentityPublicKey> =
                keys.iter().map(|key| key.public_key.clone()).collect();

            let reproduced =
                derive_identity_signing_keys(&seed(), Network::Testnet, 0, &public_keys)
                    .expect("derives");
            let signing: Vec<&IdentityKeyWithPrivateKey> = keys
                .iter()
                .filter(|key| key.public_key.key_type().signs_with_private_key())
                .collect();
            assert_eq!(signing.len(), 5);
            assert_eq!(reproduced.len(), signing.len());
            for (reproduced, key) in reproduced.iter().zip(signing) {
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
            let keys =
                derive_new_identity_keys(&seed(), Network::Testnet, 0, PlatformVersion::latest())
                    .expect("derives");
            let mut public_keys: Vec<IdentityPublicKey> =
                keys.iter().map(|key| key.public_key.clone()).collect();
            let mut out_of_reach = public_keys[1].clone();
            out_of_reach.set_id(1 << 31);
            public_keys.push(out_of_reach);
            let reproduced =
                derive_identity_signing_keys(&seed(), Network::Testnet, 0, &public_keys)
                    .expect("derives");
            // The six keys of a new identity but its key exchange recipient key, which signs
            // nothing
            assert_eq!(reproduced.len(), 5);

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

        /// One key signs when the seed reproduces it, with the signature Platform checks for
        /// its type. A key the seed does not reproduce (another identity's, one at a key id the
        /// tree cannot reach, a disabled one) and a key that signs nothing give `None`, for a
        /// caller to try its next key. An identity index no seed derives at is a refusal.
        #[test]
        fn should_sign_with_one_key_the_seed_reproduces_and_give_none_for_any_other() {
            let keys =
                derive_new_identity_keys(&seed(), Network::Testnet, 0, PlatformVersion::latest())
                    .expect("derives");
            let data = [0x4D; 32];
            let sign = |identity_index: u32, public_key: &IdentityPublicKey| {
                sign_with_seed_identity_key(
                    &seed(),
                    Network::Testnet,
                    identity_index,
                    public_key,
                    &data,
                )
            };
            let mut signed = 0;
            for key in &keys {
                let signature = sign(0, &key.public_key).expect("no failure");
                if !key.public_key.key_type().signs_with_private_key() {
                    assert_eq!(
                        signature,
                        None,
                        "{} signs nothing",
                        key.public_key.key_type()
                    );
                    continue;
                }
                let signature = signature.expect("the seed reproduces its own key");
                assert_eq!(
                    signature,
                    key.public_key
                        .key_type()
                        .sign_with_private_key(key.private_key.as_slice(), &data)
                        .expect("dpp signs")
                );
                signed += 1;
                // The same key of another identity of the wallet is not this seed slot's
                assert_eq!(sign(1, &key.public_key).expect("no failure"), None);
            }
            assert!(signed >= 4, "a new identity's signing keys");

            let signing = &keys[0].public_key;
            let mut out_of_reach = signing.clone();
            out_of_reach.set_id(1 << 31);
            assert_eq!(sign(0, &out_of_reach).expect("no failure"), None);
            let mut disabled = signing.clone();
            disabled.set_disabled_at(1);
            assert_eq!(sign(0, &disabled).expect("no failure"), None);
            assert!(matches!(
                sign(1 << 31, signing),
                Err(crate::Error::InvalidRequest(_))
            ));
        }

        /// An identity is found by the hash of the MASTER key it registered, which is the
        /// first hash its index is looked up by.
        #[test]
        fn should_find_an_identity_by_its_registered_master_key_hash() {
            use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
            let keys =
                derive_new_identity_keys(&seed(), Network::Testnet, 3, PlatformVersion::latest())
                    .expect("derives");
            let registered = keys[MASTER_KEY_ID as usize]
                .public_key
                .public_key_hash()
                .expect("a hash");
            assert_eq!(
                master_key_hash(&seed(), Network::Testnet, 3).expect("derives"),
                registered
            );
            assert_eq!(
                master_key_hashes(&seed(), Network::Testnet, 3).expect("derives")[0],
                MasterKeyHash {
                    key_type: NEW_IDENTITY_MASTER_KEY_TYPE,
                    hash: registered
                }
            );
        }

        /// The four keys the legacy JavaScript SDK (`dash`) registers a new identity with: the
        /// types of `createIdentityKeys` in packages/js-dash-sdk, at key ids 0 to 3 of an
        /// identity index. That SDK derives them through wasm-dpp and pins the same hashes
        /// (`should make the keys the Rust wallet derives`, Client.spec.ts), so one mnemonic
        /// gives the same keys in both.
        #[test]
        fn should_derive_the_keys_the_javascript_sdk_registers() {
            use dpp::util::hash::hash_single;
            for (key_id, key_type, public_key_sha256) in [
                (
                    0,
                    KeyType::ML_DSA_65_ECDSA_P384,
                    "e1abb47a4ac434b914214667e8658a1e6c7d8e4ce1a164aa1dd01aba4d8c6828",
                ),
                (
                    1,
                    KeyType::ML_DSA_65,
                    "c180c1ab4d29d6d238c1ad778712eb79a17d80cf2faa830d6b488e482484bb75",
                ),
                (
                    2,
                    KeyType::ML_DSA_65,
                    "20bb003de00cd2656b638d6271497430db26f2bac337bad14b94d1497ef61483",
                ),
                (
                    3,
                    KeyType::ML_DSA_65,
                    "36acf2fb5de411bb8ef863831ca6b9a62a01cc282f7621f7f6fa1e7dee041aae",
                ),
            ] {
                let derived = derive_identity_key(&seed(), Network::Testnet, key_type, 1, key_id)
                    .expect("derives");
                assert_eq!(derived.private_key.len(), key_type.private_key_size());
                assert_eq!(
                    hex::encode(hash_single(&derived.public_key_data)),
                    public_key_sha256,
                    "key {key_id}"
                );
            }
        }

        /// An index is looked up by the MASTER key a new identity registers, then by the
        /// secp256k1 key an identity registered before protocol version 16 carries, then by a
        /// MASTER key of every other type the seed derives, Platform indexes by its hash and
        /// Platform takes a new MASTER key of. Pinned so that a change of dpp's rules that adds or removes a
        /// lookup shows here: each one is a key pair and a query for every index searched.
        #[test]
        fn should_look_an_index_up_by_every_master_key_type_platform_takes() {
            assert_eq!(
                master_key_types().expect("the rule of the latest version"),
                vec![
                    KeyType::ML_DSA_65_ECDSA_P384,
                    KeyType::ECDSA_SECP256K1,
                    KeyType::SLH_DSA_SHA2_128S,
                ]
            );
        }

        /// Each hash of a seed-tree key type is the hash Platform indexes the MASTER key of
        /// that type by, derived at key 0 of the identity index, and Platform at the latest
        /// protocol version takes an identity whose MASTER key is of that type.
        #[test]
        fn should_hash_the_master_key_of_each_type_at_key_0_of_the_identity_index() {
            use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
            let hashes = master_key_hashes(&seed(), Network::Testnet, 2).expect("derives");
            assert_eq!(
                hashes.iter().map(|hash| hash.key_type).collect::<Vec<_>>(),
                master_key_types().expect("the rule")
            );
            for MasterKeyHash { key_type, hash } in hashes {
                if key_type == KeyType::ECDSA_SECP256K1 {
                    continue;
                }
                let derived =
                    derive_identity_key(&seed(), Network::Testnet, key_type, 2, MASTER_KEY_ID)
                        .expect("derives");
                let master = super::key(
                    MASTER_KEY_ID,
                    key_type,
                    SecurityLevel::MASTER,
                    derived.public_key_data,
                );
                assert_eq!(
                    master.public_key_hash().expect("a hash"),
                    hash,
                    "{key_type}"
                );
                check_identity_create_keys(PlatformVersion::latest().protocol_version, [&master])
                    .unwrap_or_else(|error| panic!("{key_type}: {error}"));
            }
        }

        /// The secp256k1 hash is the hash of the compressed public key at DIP-9's BIP32
        /// identity authentication path, `m/9'/coin_type'/5'/0'/0'/identity_index'/0'`, the
        /// MASTER key a wallet registered an identity with before protocol version 16, which
        /// Platform took then.
        #[test]
        fn should_hash_the_secp256k1_master_key_of_the_bip32_identity_path() {
            use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
            use dpp::key_wallet::bip32::{DerivationPath, ExtendedPrivKey, ExtendedPubKey};
            use std::str::FromStr;
            for (network, path) in [
                (Network::Testnet, "m/9'/1'/5'/0'/0'/2'/0'"),
                (Network::Mainnet, "m/9'/5'/5'/0'/0'/2'/0'"),
            ] {
                let path = DerivationPath::from_str(path).expect("a path");
                let derived = ExtendedPrivKey::new_master(network, &seed())
                    .expect("a master key")
                    .derive_priv(&path)
                    .expect("derives");
                let master = super::key(
                    MASTER_KEY_ID,
                    KeyType::ECDSA_SECP256K1,
                    SecurityLevel::MASTER,
                    ExtendedPubKey::from_priv(&derived)
                        .public_key
                        .to_compressed()
                        .to_vec(),
                );
                assert_eq!(
                    master_key_hash_of_type(&seed(), network, KeyType::ECDSA_SECP256K1, 2)
                        .expect("derives"),
                    master.public_key_hash().expect("a hash"),
                    "{network}"
                );
                check_identity_create_keys(15, [&master]).expect("taken before version 16");
            }
            assert!(matches!(
                master_key_hash_of_type(
                    &seed(),
                    Network::Testnet,
                    KeyType::ECDSA_SECP256K1,
                    1 << 31
                ),
                Err(crate::Error::InvalidRequest(_))
            ));
        }
    }

    #[cfg(all(feature = "core_key_wallet", not(feature = "key-exchange-contract")))]
    mod no_key_exchange_contract {
        use super::super::*;
        use crate::Error;
        use dpp::dashcore::Network;
        use dpp::version::PlatformVersion;

        /// A build without the key exchange contract refuses a new identity's keys at a version
        /// that has the contract, rather than give the set without its two key exchange keys,
        /// and gives the four where the version has none.
        #[test]
        fn should_refuse_a_version_with_key_exchanges_without_the_feature() {
            let seed = [7u8; 64];
            assert!(matches!(
                derive_new_identity_keys(&seed, Network::Testnet, 0, PlatformVersion::latest()),
                Err(Error::InvalidRequest(_))
            ));
            let keys = derive_new_identity_keys(
                &seed,
                Network::Testnet,
                0,
                PlatformVersion::get(15).expect("protocol version 15"),
            )
            .expect("derives");
            assert_eq!(keys.len(), NEW_IDENTITY_KEYS.len());
        }
    }

    #[cfg(all(
        feature = "core_key_wallet",
        feature = "key-exchange-contract",
        feature = "mocks"
    ))]
    mod search {
        use super::super::derivation::{
            gives_every_signing_key, HASH_ONLY_MASTER_KEY_MAX_IDENTITIES,
        };
        use super::super::*;
        use crate::platform::types::identity::{NonUniquePublicKeyHashQuery, PublicKeyHash};
        use crate::SdkBuilder;
        use dpp::dashcore::Network;
        use dpp::identity::accessors::IdentityGettersV0;
        use dpp::identity::contract_bounds::ContractBounds;
        use dpp::identity::identity_public_key::accessors::v0::{
            IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
        };
        use dpp::identity::v0::IdentityV0;
        use dpp::identity::Identity;
        use dpp::key_wallet::bip32::{DerivationPath, ExtendedPrivKey, ExtendedPubKey};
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
            let keys = derive_new_identity_keys(
                &seed(),
                Network::Testnet,
                identity_index,
                PlatformVersion::latest(),
            )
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

        /// The data of the MASTER key of `key_type` the seed derives at `identity_index`.
        fn master_key_data(identity_index: u32, key_type: KeyType) -> Vec<u8> {
            if key_type == KeyType::ECDSA_SECP256K1 {
                use std::str::FromStr;
                let path =
                    DerivationPath::from_str(&format!("m/9'/1'/5'/0'/0'/{identity_index}'/0'"))
                        .expect("a path");
                let derived = ExtendedPrivKey::new_master(Network::Testnet, &seed())
                    .expect("a master key")
                    .derive_priv(&path)
                    .expect("derives");
                return ExtendedPubKey::from_priv(&derived)
                    .public_key
                    .to_compressed()
                    .to_vec();
            }
            derive_identity_key(
                &seed(),
                Network::Testnet,
                key_type,
                identity_index,
                MASTER_KEY_ID,
            )
            .expect("derives")
            .public_key_data
        }

        /// An identity whose only key is the key of `key_type` the seed derives at key 0 of
        /// `identity_index`, held at `security_level`.
        fn identity_with_key(
            identity_index: u32,
            key_type: KeyType,
            security_level: dpp::identity::SecurityLevel,
            id: u8,
        ) -> Identity {
            let key = super::key(
                MASTER_KEY_ID,
                key_type,
                security_level,
                master_key_data(identity_index, key_type),
            );
            Identity::V0(IdentityV0 {
                id: Identifier::new([id; 32]),
                public_keys: [(MASTER_KEY_ID, key)].into(),
                balance: 0,
                revision: 0,
            })
        }

        /// An identity whose only key is the MASTER key of `key_type` the seed derives at
        /// `identity_index`.
        fn identity_with_master(identity_index: u32, key_type: KeyType, id: u8) -> Identity {
            identity_with_key(
                identity_index,
                key_type,
                dpp::identity::SecurityLevel::MASTER,
                id,
            )
        }

        /// A mock SDK that answers the lookups of `identity_index` by `at_index`: the
        /// identity registered with a MASTER key of that type, if any, and no identity for
        /// every other type.
        async fn expect_lookups(
            sdk: &mut crate::Sdk,
            identity_index: u32,
            at_index: &[(KeyType, Identity)],
        ) {
            if at_index.is_empty() {
                expect_hash160_holders(sdk, identity_index, &[]).await;
            }
            for MasterKeyHash { key_type, hash } in
                master_key_hashes(&seed(), Network::Testnet, identity_index).expect("derives")
            {
                let answer = at_index
                    .iter()
                    .find(|(registered, _)| *registered == key_type)
                    .map(|(_, identity)| identity.clone());
                sdk.mock()
                    .expect_fetch(PublicKeyHash(hash), answer)
                    .await
                    .expect("expect the lookup");
            }
        }

        /// Answers the lookups of `identity_index` by its hash-only MASTER keys: the one by the
        /// hash of its secp256k1 key by `holders`, in the order of their ids, and the other by no
        /// identity.
        async fn expect_hash160_holders(
            sdk: &mut crate::Sdk,
            identity_index: u32,
            holders: &[Identity],
        ) {
            let hashes = hash_only_master_key_hashes(&seed(), Network::Testnet, identity_index)
                .expect("derives");
            for asked in hashes {
                let holders = match asked.key_type {
                    KeyType::ECDSA_HASH160 => holders,
                    _ => &[],
                };
                expect_hash_only_holders(sdk, asked.hash, holders).await;
            }
        }

        /// Answers the lookup by the hash-only key `key_hash` by `holders`, one to a query.
        async fn expect_hash_only_holders(
            sdk: &mut crate::Sdk,
            key_hash: [u8; 20],
            holders: &[Identity],
        ) {
            let mut after = None;
            for answer in holders.iter().map(Some).chain([None]) {
                let query = NonUniquePublicKeyHashQuery { key_hash, after };
                sdk.mock()
                    .expect_fetch(query, answer.cloned())
                    .await
                    .expect("expect the lookup");
                after = answer.map(|identity| identity.id().to_buffer());
            }
        }

        /// Answers every [`master_key_hashes`] lookup of index 0 by no identity and the one by the
        /// hash-only key by `holders`.
        async fn sdk_with_hash160_holders(holders: Vec<Identity>) -> crate::Sdk {
            let mut sdk = sdk_without_unique_holders().await;
            expect_hash160_holders(&mut sdk, 0, &holders).await;
            sdk
        }

        /// The hash of the secp256k1 key the seed gives at `key_id` of index 0, as a key.
        fn hash160_key(key_id: u32, level: SecurityLevel) -> IdentityPublicKey {
            use dpp::util::hash::ripemd160_sha256;
            let path: DerivationPath = format!("m/9'/1'/5'/0'/0'/0'/{key_id}'")
                .parse()
                .expect("a path");
            let private_key = ExtendedPrivKey::new_master(Network::Testnet, &seed())
                .and_then(|master| master.derive_priv(&path))
                .expect("derives");
            let public_key = ExtendedPubKey::from_priv(&private_key).public_key;
            let data = ripemd160_sha256(&public_key.to_compressed()).to_vec();
            super::key(key_id, KeyType::ECDSA_HASH160, level, data)
        }

        fn identity_of(id: u8, balance: u64, keys: Vec<IdentityPublicKey>) -> Identity {
            Identity::V0(IdentityV0 {
                id: Identifier::new([id; 32]),
                public_keys: keys.into_iter().map(|key| (key.id(), key)).collect(),
                balance,
                revision: 0,
            })
        }

        /// A MASTER and a HIGH key as Dash Evo Tool registered them: hashes of the seed's keys.
        fn hash160_identity(id: u8, balance: u64) -> Identity {
            identity_of(
                id,
                balance,
                vec![
                    hash160_key(0, SecurityLevel::MASTER),
                    hash160_key(1, SecurityLevel::HIGH),
                ],
            )
        }

        fn foreign_key(key_id: u32) -> IdentityPublicKey {
            super::key(
                key_id,
                KeyType::ECDSA_HASH160,
                SecurityLevel::CRITICAL,
                vec![0x99; 20],
            )
        }

        async fn look_up_index_0(sdk: &crate::Sdk) -> IdentityIndexLookup {
            look_up_seed_identity_index(sdk, &seed(), Network::Testnet, 0)
                .await
                .expect("the hashes derive")
        }

        fn found_ids(lookup: &IdentityIndexLookup) -> Vec<Identifier> {
            lookup
                .found
                .iter()
                .map(|found| found.identity.id())
                .collect()
        }

        #[tokio::test]
        async fn should_find_an_identity_that_holds_the_hash_of_the_seeds_master_key() {
            let identity = hash160_identity(0x12, 0);
            let sdk = sdk_with_hash160_holders(vec![identity.clone()]).await;
            let lookup = look_up_index_0(&sdk).await;
            assert_eq!(found_ids(&lookup), vec![identity.id()]);
            assert_eq!(lookup.found[0].key_type, KeyType::ECDSA_HASH160);
            assert!(lookup.unanswered.is_empty() && lookup.unverified.is_empty());
        }

        /// An identity found by one of the main MASTER keys ends the lookup: the mock would fail
        /// a query by the hash-only one.
        #[tokio::test]
        async fn should_not_ask_by_a_hash_only_key_where_a_main_one_finds_an_identity() {
            let mut sdk = mock_sdk();
            let at_index = [(NEW_IDENTITY_MASTER_KEY_TYPE, identity_at(0))];
            expect_lookups(&mut sdk, 0, &at_index).await;
            let lookup = look_up_index_0(&sdk).await;
            assert_eq!(found_ids(&lookup), vec![identity_at(0).id()]);
            assert!(lookup.unanswered.is_empty());
        }

        /// Anyone can register an identity naming the hash of the wallet's MASTER key and add
        /// keys of their own. It is not taken for the wallet's, wherever it stands among the
        /// identities with the hash, and its index is not free.
        #[tokio::test]
        async fn should_not_take_an_identity_with_a_foreign_key_for_the_seeds() {
            let mut planted = hash160_identity(0x01, 1_000_000);
            planted.public_keys_mut().insert(2, foreign_key(2));
            let own = hash160_identity(0x02, 5);

            let sdk = sdk_with_hash160_holders(vec![planted.clone(), own.clone()]).await;
            let lookup = look_up_index_0(&sdk).await;
            assert_eq!(found_ids(&lookup), vec![own.id()]);
            assert_eq!(lookup.unverified, vec![planted.id()]);

            let mut sdk = sdk_with_hash160_holders(vec![planted.clone()]).await;
            let lookup = look_up_index_0(&sdk).await;
            assert!(lookup.found.is_empty() && !lookup.is_empty_index());
            expect_lookups(&mut sdk, 1, &[]).await;
            assert!(find_identities_from_seed(&sdk, &seed(), 0, Some(1))
                .await
                .expect("index 0 counts as used, index 1 is empty")
                .is_empty());
        }

        /// A foreign key that can no longer sign, or that only encrypts or decrypts, does not
        /// speak against the identity.
        #[tokio::test]
        async fn should_find_an_identity_whose_foreign_keys_cannot_sign() {
            let mut disabled = foreign_key(2);
            disabled.set_disabled_at(1);
            let mut own = hash160_identity(0x02, 5);
            own.public_keys_mut().insert(2, disabled);
            for (key_id, purpose) in [(3, Purpose::ENCRYPTION), (4, Purpose::DECRYPTION)] {
                let mut key = foreign_key(key_id);
                key.set_purpose(purpose);
                own.public_keys_mut().insert(key_id, key);
            }
            let sdk = sdk_with_hash160_holders(vec![own.clone()]).await;
            assert_eq!(found_ids(&look_up_index_0(&sdk).await), vec![own.id()]);

            let expired = foreign_key(5).with_limits(None, Some(10));
            own.public_keys_mut().insert(5, expired);
            let gives_all_at =
                |now_ms| gives_every_signing_key(&seed(), Network::Testnet, 0, &own, now_ms);
            assert!(gives_all_at(10));
            assert!(!gives_all_at(9));
        }

        /// Whoever planted the identity chose the key's limits, bounds and flags, so none of them
        /// excuses it.
        #[tokio::test]
        async fn should_not_excuse_a_foreign_key_for_its_limits_bounds_or_read_only_flag() {
            let limited = foreign_key(2).with_limits(Some(u64::MAX), Some(u64::MAX));
            let mut bound = foreign_key(2);
            let IdentityPublicKey::V0(key) = &mut bound else {
                panic!("the fixture builds version 0 keys");
            };
            key.contract_bounds = Some(ContractBounds::SingleContract {
                id: Identifier::new([9; 32]),
            });
            let mut read_only = foreign_key(2);
            read_only.set_read_only(true);
            for foreign in [limited, bound, read_only] {
                let mut planted = hash160_identity(0x01, 0);
                planted.public_keys_mut().insert(2, foreign);
                let id = planted.id();
                let sdk = sdk_with_hash160_holders(vec![planted]).await;
                let lookup = look_up_index_0(&sdk).await;
                assert!(lookup.found.is_empty());
                assert_eq!(lookup.unverified, vec![id]);
            }
        }

        #[tokio::test]
        async fn should_put_the_identity_with_the_most_credits_first() {
            let poor = hash160_identity(0x01, 5);
            let rich = hash160_identity(0x02, 1_000);
            let sdk = sdk_with_hash160_holders(vec![poor.clone(), rich.clone()]).await;
            assert_eq!(
                found_ids(&look_up_index_0(&sdk).await),
                vec![rich.id(), poor.id()]
            );
        }

        /// The mock answers no query after the first identity, so the reading ends early. Another
        /// holder may come before it, so none is taken, and the type is reported as unanswered.
        #[tokio::test]
        async fn should_report_a_hash_whose_identities_were_not_all_read() {
            let own = hash160_identity(0x02, 5);
            let mut sdk = sdk_with_hash160_holders(vec![own.clone()]).await;
            let hash =
                hash_only_master_key_hashes(&seed(), Network::Testnet, 0).expect("derives")[0];
            sdk.mock()
                .remove_fetch_expectation::<Identity, _>(NonUniquePublicKeyHashQuery {
                    key_hash: hash.hash,
                    after: Some(own.id().to_buffer()),
                })
                .await;
            let lookup = look_up_index_0(&sdk).await;
            assert!(lookup.found.is_empty() && !lookup.is_empty_index());
            assert_eq!(lookup.unanswered[0].0, KeyType::ECDSA_HASH160);
        }

        /// As many identities as a lookup reads are all found; with one more, the reading is
        /// reported as unfinished.
        #[tokio::test]
        async fn should_tell_a_full_list_of_holders_from_one_that_goes_on() {
            let holders = |count: usize| -> Vec<Identity> {
                (0..count).map(|id| hash160_identity(id as u8, 0)).collect()
            };
            let max = HASH_ONLY_MASTER_KEY_MAX_IDENTITIES;
            for (count, too_many) in [(max, false), (max + 1, true)] {
                let sdk = sdk_with_hash160_holders(holders(count)).await;
                let lookup = look_up_index_0(&sdk).await;
                assert_eq!(lookup.found.len(), count);
                assert!(lookup.unanswered.is_empty());
                assert_eq!(lookup.too_many_holders, too_many);
            }
        }

        /// The MASTER key of index 0 in its hashed composite form, the key the seed derives in the
        /// branch of that type.
        fn hashed_composite_identity(id: u8) -> Identity {
            let key_type = KeyType::ML_DSA_65_ECDSA_P384_HASH256;
            let derived =
                derive_identity_key(&seed(), Network::Testnet, key_type, 0, 0).expect("derives");
            let master = super::key(0, key_type, SecurityLevel::MASTER, derived.public_key_data);
            identity_of(id, 0, vec![master])
        }

        fn hash_of(key_type: KeyType) -> [u8; 20] {
            hash_only_master_key_hashes(&seed(), Network::Testnet, 0)
                .expect("derives")
                .into_iter()
                .find(|asked| asked.key_type == key_type)
                .expect("a hash-only key type the index is looked up by")
                .hash
        }

        /// An sdk that answers the [`master_key_hashes`] lookups of index 0 by no identity.
        async fn sdk_without_unique_holders() -> crate::Sdk {
            let mut sdk = mock_sdk();
            for hash in master_key_hashes(&seed(), Network::Testnet, 0).expect("derives") {
                sdk.mock()
                    .expect_fetch(PublicKeyHash(hash.hash), None::<Identity>)
                    .await
                    .expect("expect the lookup");
            }
            sdk
        }

        #[tokio::test]
        async fn should_find_an_identity_by_its_hashed_composite_master_key() {
            let own = hashed_composite_identity(0x0E);
            let mut sdk = sdk_without_unique_holders().await;
            expect_hash_only_holders(&mut sdk, hash_of(KeyType::ECDSA_HASH160), &[]).await;
            let hashed = KeyType::ML_DSA_65_ECDSA_P384_HASH256;
            expect_hash_only_holders(&mut sdk, hash_of(hashed), std::slice::from_ref(&own)).await;
            let lookup = look_up_index_0(&sdk).await;
            assert_eq!(found_ids(&lookup), vec![own.id()]);
            assert_eq!(lookup.found[0].key_type, hashed);
            assert!(lookup.unanswered.is_empty() && lookup.unverified.is_empty());
        }

        /// An identity that names both hash-only keys and cannot be verified is reported once.
        #[tokio::test]
        async fn should_report_an_unverified_identity_that_both_hashes_find_once() {
            let mut planted = hashed_composite_identity(0x0E);
            let mut second_master = hash160_key(0, SecurityLevel::MASTER);
            second_master.set_id(1);
            planted.public_keys_mut().insert(1, second_master);
            planted.public_keys_mut().insert(2, foreign_key(2));
            let mut sdk = sdk_without_unique_holders().await;
            for key_type in [
                KeyType::ECDSA_HASH160,
                KeyType::ML_DSA_65_ECDSA_P384_HASH256,
            ] {
                let holders = std::slice::from_ref(&planted);
                expect_hash_only_holders(&mut sdk, hash_of(key_type), holders).await;
            }
            let lookup = look_up_index_0(&sdk).await;
            assert!(lookup.found.is_empty());
            assert_eq!(lookup.unverified, vec![planted.id()]);
        }

        /// Anyone can register an identity naming one of the hashes. It is not taken while the other
        /// hash, which may find the wallet's own, went unanswered.
        #[tokio::test]
        async fn should_take_no_identity_found_by_one_hash_while_the_other_went_unanswered() {
            for (answered, holder, failed) in [
                (
                    KeyType::ECDSA_HASH160,
                    hash160_identity(0x01, 5),
                    KeyType::ML_DSA_65_ECDSA_P384_HASH256,
                ),
                (
                    KeyType::ML_DSA_65_ECDSA_P384_HASH256,
                    hashed_composite_identity(0x0E),
                    KeyType::ECDSA_HASH160,
                ),
            ] {
                let mut sdk = sdk_without_unique_holders().await;
                expect_hash_only_holders(&mut sdk, hash_of(answered), &[holder]).await;
                let lookup = look_up_index_0(&sdk).await;
                assert!(lookup.found.is_empty() && !lookup.is_empty_index());
                assert_eq!(lookup.unanswered[0].0, failed);
            }
        }

        /// Too many holders of one key do not hide that the query by the other failed: the search
        /// ends with its error, since the identity may be the one that key finds.
        #[tokio::test]
        async fn should_report_a_failed_query_beside_a_key_too_many_identities_hold() {
            let holders: Vec<Identity> = (0..=HASH_ONLY_MASTER_KEY_MAX_IDENTITIES)
                .map(|id| hash160_identity(id as u8, 0))
                .collect();
            let mut sdk = sdk_without_unique_holders().await;
            expect_hash_only_holders(&mut sdk, hash_of(KeyType::ECDSA_HASH160), &holders).await;
            let lookup = look_up_index_0(&sdk).await;
            assert!(lookup.too_many_holders);
            assert_eq!(
                lookup.unanswered[0].0,
                KeyType::ML_DSA_65_ECDSA_P384_HASH256
            );
            assert!(find_identities_from_seed(&sdk, &seed(), 0, Some(1))
                .await
                .is_err());
        }

        /// Anyone can register more identities with the hash of the seed's key than a lookup
        /// reads, in any role. The search goes on past that index and finds the ones after it.
        #[tokio::test]
        async fn should_search_on_past_an_index_whose_hash_too_many_identities_hold() {
            let elsewhere = |id: u8| {
                let mut key = hash160_key(0, SecurityLevel::HIGH);
                key.set_id(1);
                identity_of(id, 0, vec![key])
            };
            let holders = (0..=HASH_ONLY_MASTER_KEY_MAX_IDENTITIES)
                .map(|id| elsewhere(id as u8))
                .collect();
            let mut sdk = sdk_with_hash160_holders(holders).await;
            let own = identity_at(1);
            expect_lookups(&mut sdk, 1, &[(NEW_IDENTITY_MASTER_KEY_TYPE, own.clone())]).await;
            expect_lookups(&mut sdk, 2, &[]).await;

            let found = find_identities_from_seed(&sdk, &seed(), 0, Some(1))
                .await
                .expect("searches");
            assert_eq!(found.len(), 1);
            assert_eq!(
                (found[0].identity_index, found[0].identity.id()),
                (1, own.id())
            );
        }

        fn mock_sdk() -> crate::Sdk {
            SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .build()
                .expect("mock sdk")
        }

        /// The search finds the identities at indices 0 and 2, steps over the empty index 1,
        /// and stops after two empty indices in a row (3 and 4); it asks for no index after.
        #[tokio::test]
        async fn should_find_the_identities_up_to_the_gap_limit() {
            let mut sdk = mock_sdk();
            for identity_index in 0..=4 {
                let at_index: Vec<(KeyType, Identity)> = matches!(identity_index, 0 | 2)
                    .then(|| (NEW_IDENTITY_MASTER_KEY_TYPE, identity_at(identity_index)))
                    .into_iter()
                    .collect();
                expect_lookups(&mut sdk, identity_index, &at_index).await;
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

        /// An identity of more keys than a plain fetch returns is found like any other, and does
        /// not end the search for the ones after it.
        #[tokio::test]
        async fn should_find_an_identity_of_many_keys_and_the_ones_after_it() {
            use crate::platform::types::identity_with_keys::WHOLE_IDENTITY_MAX_KEYS;

            let mut large = identity_at(0);
            for key_id in 100..=100 + WHOLE_IDENTITY_MAX_KEYS as u32 {
                large.public_keys_mut().insert(key_id, foreign_key(key_id));
            }
            let mut sdk = mock_sdk();
            for (identity_index, identity) in [(0, large.clone()), (1, identity_at(1))] {
                let at_index = [(NEW_IDENTITY_MASTER_KEY_TYPE, identity)];
                expect_lookups(&mut sdk, identity_index, &at_index).await;
            }
            expect_lookups(&mut sdk, 2, &[]).await;

            let found = find_identities_from_seed(&sdk, &seed(), 0, Some(1))
                .await
                .expect("searches");
            let found: Vec<Identifier> = found.iter().map(|found| found.identity.id()).collect();
            assert_eq!(found, vec![large.id(), identity_at(1).id()]);
        }

        /// An identity registered with a MASTER key of the other post-quantum type Platform
        /// takes is found too, and identities registered at one index with MASTER keys of
        /// different types are both returned, the one of the type a new identity registers
        /// first. An identity whose MASTER key is of a type Platform takes no more is not asked
        /// for, so its index counts as empty.
        #[tokio::test]
        async fn should_find_an_identity_by_a_master_key_of_any_type_platform_takes() {
            let slh_dsa = identity_with_master(0, KeyType::SLH_DSA_SHA2_128S, 0x08);
            let composite = identity_with_master(1, KeyType::ML_DSA_65_ECDSA_P384, 0x0b);
            let second_slh_dsa = identity_with_master(1, KeyType::SLH_DSA_SHA2_128S, 0x09);
            let ml_dsa_65 = identity_with_master(2, KeyType::ML_DSA_65, 0x65);
            let mut sdk = mock_sdk();
            expect_lookups(
                &mut sdk,
                0,
                &[(KeyType::SLH_DSA_SHA2_128S, slh_dsa.clone())],
            )
            .await;
            expect_lookups(
                &mut sdk,
                1,
                &[
                    (KeyType::SLH_DSA_SHA2_128S, second_slh_dsa.clone()),
                    (KeyType::ML_DSA_65_ECDSA_P384, composite.clone()),
                ],
            )
            .await;
            expect_lookups(&mut sdk, 2, &[(KeyType::ML_DSA_65, ml_dsa_65)]).await;
            expect_hash160_holders(&mut sdk, 2, &[]).await;

            let found = find_identities_from_seed(&sdk, &seed(), 0, Some(1))
                .await
                .expect("searches");
            let found: Vec<(u32, Identifier)> = found
                .iter()
                .map(|found| (found.identity_index, found.identity.id()))
                .collect();
            assert_eq!(
                found,
                vec![
                    (0, slh_dsa.id()),
                    (1, composite.id()),
                    (1, second_slh_dsa.id())
                ]
            );
        }

        /// A search goes on past the identities a wallet registered before protocol version
        /// 16: their indices are used, not empty, so the post-quantum identity registered
        /// after them is reached with a gap limit of 1.
        #[tokio::test]
        async fn should_not_take_the_index_of_a_secp256k1_identity_for_empty() {
            let first = identity_with_master(0, KeyType::ECDSA_SECP256K1, 0x01);
            let second = identity_with_master(1, KeyType::ECDSA_SECP256K1, 0x02);
            let third = identity_at(2);
            let mut sdk = mock_sdk();
            expect_lookups(&mut sdk, 0, &[(KeyType::ECDSA_SECP256K1, first.clone())]).await;
            expect_lookups(&mut sdk, 1, &[(KeyType::ECDSA_SECP256K1, second.clone())]).await;
            expect_lookups(
                &mut sdk,
                2,
                &[(NEW_IDENTITY_MASTER_KEY_TYPE, third.clone())],
            )
            .await;
            expect_lookups(&mut sdk, 3, &[]).await;

            let found = find_identities_from_seed(&sdk, &seed(), 0, Some(1))
                .await
                .expect("searches");
            let found: Vec<(u32, Identifier)> = found
                .iter()
                .map(|found| (found.identity_index, found.identity.id()))
                .collect();
            assert_eq!(
                found,
                vec![(0, first.id()), (1, second.id()), (2, third.id())]
            );
            // The signing keys of the seed's own trees: none for the secp256k1 identity.
            assert!(derive_identity_signing_keys(
                &seed(),
                Network::Testnet,
                0,
                first.public_keys().values()
            )
            .expect("derives")
            .is_empty());
        }

        /// A new identity is proved by its composite MASTER key alone: its other keys are not at
        /// MASTER, so only that type's key pair is made, and its hash is the one the identity
        /// carries at its own index and not at another. An identity of the secp256k1 type is
        /// proved by it the same way. A key held only below MASTER, or a hash-only key, gives no
        /// type to prove the identity by, and a hash-only MASTER key carries nothing even when
        /// asked for by its own type and hash.
        #[test]
        fn should_prove_an_identity_by_the_master_key_types_it_carries() {
            let hash_at = |key_type: KeyType, identity_index: u32| MasterKeyHash {
                key_type,
                hash: master_key_hash_of_type(&seed(), Network::Testnet, key_type, identity_index)
                    .expect("derives"),
            };
            let identity = identity_at(2);
            assert_eq!(
                master_key_types_of(&identity).expect("the rule"),
                vec![KeyType::ML_DSA_65_ECDSA_P384]
            );
            let composite = hash_at(KeyType::ML_DSA_65_ECDSA_P384, 2);
            assert_eq!(
                composite,
                master_key_hashes(&seed(), Network::Testnet, 2).expect("derives")[0]
            );
            assert!(carries_master_key(&identity, &composite));
            assert!(!carries_master_key(
                &identity,
                &hash_at(KeyType::ML_DSA_65_ECDSA_P384, 3)
            ));

            // Registered on a development network before the type was refused at MASTER: not
            // searched for, and still proved by its own key.
            for key_type in [KeyType::ML_DSA_65, KeyType::ML_DSA_44] {
                let registered = identity_with_master(5, key_type, 0x08);
                assert!(!master_key_types().expect("the rule").contains(&key_type));
                assert_eq!(
                    master_key_types_of(&registered).expect("the rule"),
                    vec![key_type]
                );
                assert!(carries_master_key(&registered, &hash_at(key_type, 5)));
                assert!(!carries_master_key(&registered, &hash_at(key_type, 6)));
            }

            let secp256k1 = identity_with_master(4, KeyType::ECDSA_SECP256K1, 0x05);
            assert_eq!(
                master_key_types_of(&secp256k1).expect("the rule"),
                vec![KeyType::ECDSA_SECP256K1]
            );
            assert!(carries_master_key(
                &secp256k1,
                &hash_at(KeyType::ECDSA_SECP256K1, 4)
            ));

            let below_master = identity_with_key(
                0,
                KeyType::ML_DSA_65,
                dpp::identity::SecurityLevel::HIGH,
                0x06,
            );
            let hash_only = Identity::V0(IdentityV0 {
                id: Identifier::new([0x07; 32]),
                public_keys: [(
                    MASTER_KEY_ID,
                    super::key(
                        MASTER_KEY_ID,
                        KeyType::ECDSA_HASH160,
                        dpp::identity::SecurityLevel::MASTER,
                        vec![0x07; 20],
                    ),
                )]
                .into(),
                balance: 0,
                revision: 0,
            });
            assert!(!carries_master_key(
                &hash_only,
                &MasterKeyHash {
                    key_type: KeyType::ECDSA_HASH160,
                    hash: [0x07; 20],
                }
            ));
            for identity in [below_master, hash_only] {
                assert_eq!(
                    master_key_types_of(&identity).expect("the rule"),
                    Vec::<KeyType>::new()
                );
            }
        }

        /// An identity that holds the key asked for in another role (here at HIGH) was not
        /// registered at the index with it as its MASTER key: the proof shows the key, the
        /// lookup checks what it is for, and the index is empty.
        #[tokio::test]
        async fn should_not_find_an_identity_that_holds_the_key_in_another_role() {
            let secondary = identity_with_key(
                0,
                KeyType::SLH_DSA_SHA2_128S,
                dpp::identity::SecurityLevel::HIGH,
                0x07,
            );
            let mut sdk = mock_sdk();
            expect_lookups(&mut sdk, 0, &[(KeyType::SLH_DSA_SHA2_128S, secondary)]).await;
            let hashes = master_key_hashes(&seed(), Network::Testnet, 0).expect("derives");
            let lookup = look_up_identity_index(&sdk, &hashes).await;
            assert!(lookup.found.is_empty());
            assert!(lookup.is_empty_index());
        }

        /// An index is empty only when every hash was answered. One that went unanswered
        /// may be the one the identity carries: the lookup reports it, and the search fails
        /// instead of counting the index as empty.
        #[tokio::test]
        async fn should_not_count_an_index_as_empty_while_a_hash_went_unanswered() {
            let hashes = master_key_hashes(&seed(), Network::Testnet, 0).expect("derives");
            let mut sdk = mock_sdk();
            // Every hash but the last is answered with no identity; the mock has no answer
            // for the last one, which fails that query.
            let (unanswered, answered) = hashes.split_last().expect("at least one hash");
            for hash in answered {
                sdk.mock()
                    .expect_fetch(PublicKeyHash(hash.hash), None::<Identity>)
                    .await
                    .expect("expect the lookup");
            }

            let lookup = look_up_identity_index(&sdk, &hashes).await;
            assert!(lookup.found.is_empty());
            assert_eq!(
                lookup
                    .unanswered
                    .iter()
                    .map(|(key_type, _)| *key_type)
                    .collect::<Vec<_>>(),
                vec![unanswered.key_type]
            );
            assert!(!lookup.is_empty_index());

            assert!(find_identities_from_seed(&sdk, &seed(), 0, Some(1))
                .await
                .is_err());
        }

        /// Every hash answered with no identity: the index is empty.
        #[tokio::test]
        async fn should_count_an_index_as_empty_when_every_hash_found_no_identity() {
            let mut sdk = mock_sdk();
            expect_lookups(&mut sdk, 0, &[]).await;
            let hashes = master_key_hashes(&seed(), Network::Testnet, 0).expect("derives");
            assert!(look_up_identity_index(&sdk, &hashes).await.is_empty_index());
        }

        #[tokio::test]
        async fn should_refuse_a_gap_limit_of_zero() {
            let sdk = mock_sdk();
            assert!(find_identities_from_seed(&sdk, &seed(), 0, Some(0))
                .await
                .is_err());
        }
    }
}
