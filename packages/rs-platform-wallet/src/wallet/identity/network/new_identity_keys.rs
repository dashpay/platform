//! The keys a new identity of the wallet registers, as the protocol version the network runs
//! admits them, the credits an identity create carrying them needs, and the check that gives a
//! registered key its derivation breadcrumb when its type alone does not.
//!
//! Where the network admits `ML_DSA_65` identity keys, a new identity registers the SDK's set
//! (`dash_sdk::platform::identity_keys::derive_new_identity_keys`). Before that the network does
//! not know the key type, so a new identity registers the classical set this module owns
//! ([`classical_new_identity_keys`]): secp256k1 keys on DIP-9's ECDSA identity path. The SDK's
//! admission rule (`check_identity_create_keys`) makes the choice, here alone: a host asks for
//! the keys of a new identity and registers what it gets.

use std::collections::BTreeSet;
use std::sync::{Arc, Weak};

use dash_sdk::platform::identity_keys::{
    check_identity_create_keys, derive_new_identity_keys, IdentityCreateKeysError,
};
use dash_sdk::platform::key_exchange::{
    key_exchange_recipient_keys, KEY_EXCHANGE_DOCUMENT_TYPE_NAME,
};
use dash_sdk::Sdk;
use dpp::data_contracts::SystemDataContract;
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::contract_bounds::ContractBounds;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyID, KeyType, Purpose, SecurityLevel};
use dpp::prelude::{Identifier, UserFeeIncrease};
use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
use dpp::version::PlatformVersion;
use key_wallet::bip32::{ChildIndex, DerivationPath, ExtendedPrivKey};
use key_wallet::Network;
use zeroize::Zeroizing;

use crate::error::PlatformWalletError;
use crate::util::now_ms;
use crate::wallet::core::WalletGeneration;
use crate::wallet::identity::crypto::{identity_key_derivation, takes_a_derivation_breadcrumb};

use super::identity_handle::{
    derive_ecdsa_identity_auth_keypair_from_master, derive_identity_key_from_seed,
    derive_identity_key_from_seed_for_key, identity_key_derivation_path, master_key_from_seed,
    IdentityWallet,
};
use super::key_admission::{
    identity_create_keys_refusal, refuse_keys_the_network_refuses, refuse_keys_the_sdk_cannot_build,
};

/// How many keys the classical set of a new identity holds ([`classical_new_identity_keys`]).
pub const CLASSICAL_NEW_IDENTITY_KEY_COUNT: u32 = 4;

/// The DashPay document type the DashPay pair the hosts register with a new identity is bound
/// to, the one the DashPay contract requires an identity encryption key bound to
/// (`requiresIdentityEncryptionBoundedKey`): what the funding minimum's estimate of that pair
/// prices ([`new_identity_funding_minimum`]).
const DASHPAY_KEYS_DOCUMENT_TYPE: &str = "contactRequest";

/// The key the identity at `identity_index` of the wallet whose BIP39 seed is `seed` holds for
/// key exchanges (`keyExchange` documents of the key exchange system contract, protocol
/// version 16), at key id `key_id`, with its private key and path: an `ML_KEM_768_ECDH_P384`
/// DECRYPTION key of MEDIUM security level, bound to that contract's `keyExchange` documents,
/// derived in the hardened tree at the slot of its key id ([`identity_key_derivation_path`]).
///
/// It is the key another identity encapsulates a key exchange to: a private entry of the key
/// exchange contract, whose sender the recipient learns only by opening it. Only an identity
/// that wants to be written a new exchange needs it. Without it, an identity still opens the
/// exchanges it wrote, through its recovery secret, and nobody can write one to it. Writing an
/// exchange takes the writer's `ML_DSA_65_ECDSA_P384` signing key instead, not this one.
///
/// An identity adds it with an identity update once it exists: an identity create takes at
/// most six keys (`max_public_keys_in_creation`), which a new identity's four keys and the
/// DashPay pair fill. [`IdentityWallet::key_exchange_key_slot`] picks `key_id` for an identity
/// of the wallet and [`IdentityWallet::key_exchange_key_at`] derives the key there.
///
/// The wallet opens an exchange with the key at the slot of the key id its envelope names
/// (`KeyExchangeCryptoProvider::key_exchange_decapsulate`), so the key must be registered
/// under the `key_id` it was derived for.
///
/// The writer's signing key, an `ML_DSA_65_ECDSA_P384` (type 11) AUTHENTICATION key of HIGH
/// or CRITICAL level, is provisioned here too once it is decided how a new identity gets it:
/// as one of its base keys at creation, or added by an identity update like this one. Until
/// then the wallet neither derives nor counts it.
pub fn key_exchange_key(
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
    key_id: KeyID,
) -> Result<NewIdentityKey, PlatformWalletError> {
    let key_type = KeyType::ML_KEM_768_ECDH_P384;
    let derived = derive_identity_key_from_seed(seed, network, key_type, identity_index, key_id)?;
    Ok(NewIdentityKey {
        key: key_exchange_public_key(key_id, derived.public_key_data),
        private_key: derived.private_key,
        derivation_path: identity_key_derivation_path(network, key_type, identity_index, key_id)?,
    })
}

/// The key a key exchange is written to, at `key_id`, with the public key `data`: an
/// `ML_KEM_768_ECDH_P384` DECRYPTION key, MEDIUM, bound to the key exchange contract's
/// `keyExchange` type. The one place its role is written down.
fn key_exchange_public_key(key_id: KeyID, data: Vec<u8>) -> IdentityPublicKey {
    IdentityPublicKeyV0 {
        id: key_id,
        purpose: Purpose::DECRYPTION,
        security_level: SecurityLevel::MEDIUM,
        contract_bounds: Some(ContractBounds::SingleContractDocumentType {
            id: SystemDataContract::KeyExchange.id(),
            document_type_name: KEY_EXCHANGE_DOCUMENT_TYPE_NAME.to_string(),
        }),
        key_type: KeyType::ML_KEM_768_ECDH_P384,
        read_only: false,
        data: data.into(),
        disabled_at: None,
    }
    .into()
}

/// Whether a network at protocol version `network_version` has the key exchange contract, read
/// from that version's system contracts: where it does, an identity that wants to be written
/// key exchanges adds [`key_exchange_key`].
fn network_has_key_exchanges_at(network_version: u32) -> Result<bool, PlatformWalletError> {
    let platform_version = PlatformVersion::get(network_version).map_err(|_| {
        PlatformWalletError::NetworkProtocolVersionUnsupported {
            network: network_version,
            latest_supported: PlatformVersion::latest().protocol_version,
        }
        .before_dispatch()
    })?;
    Ok(platform_version.system_data_contracts.key_exchange != 0)
}

/// The key ids the wallet derives an identity key at: hardened child indices, below 2^31
/// (`identity_key_derivation_path`).
const DERIVABLE_KEY_IDS: KeyID = 1 << 31;

/// The key id the key a key exchange is written to takes on `identity`: the one after its
/// highest, where the wallet can derive a key there, and otherwise the lowest id below
/// [`DERIVABLE_KEY_IDS`] it does not hold. `None` when it holds every one.
fn key_exchange_key_id(identity: &Identity) -> Option<KeyID> {
    let keys = identity.public_keys();
    match keys
        .keys()
        .max()
        .map_or(Some(0), |last| last.checked_add(1))
    {
        Some(next) if next < DERIVABLE_KEY_IDS => Some(next),
        _ => (0..DERIVABLE_KEY_IDS).find(|key_id| !keys.contains_key(key_id)),
    }
}

/// The seed the funding minimum of a new identity's keys is worked out with
/// ([`new_identity_funding_minimum`]), when no wallet's seed is at hand: the keys a new identity
/// registers have the same types, roles and sizes whatever seed derives them, and the estimate
/// reads nothing else of them.
const FUNDING_MINIMUM_SEED: [u8; 64] = [0; 64];

/// A key a new identity registers, with its private key and the path the wallet derives it at.
pub struct NewIdentityKey {
    /// The key as the identity registers it, with its key id, purpose and security level.
    pub key: IdentityPublicKey,
    /// Its private key, in the form dpp signs with (`KeyType::private_key_size`): the 32 byte
    /// scalar of a secp256k1 key, the 32 byte seed of an `ML_DSA_65` key. Wiped on drop.
    pub private_key: Zeroizing<Vec<u8>>,
    /// The path the wallet derives the key at, for its type ([`identity_key_derivation_path`]):
    /// DIP-9's ECDSA identity path for a secp256k1 key, the hardened tree's path for an
    /// `ML_DSA_65` key.
    pub derivation_path: DerivationPath,
}

impl std::fmt::Debug for NewIdentityKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NewIdentityKey")
            .field("key", &self.key)
            .field("derivation_path", &self.derivation_path)
            .finish_non_exhaustive()
    }
}

/// Where an identity of the wallet adds the key a key exchange is written to
/// ([`IdentityWallet::key_exchange_key_slot`]).
///
/// Only the wallet that gave a slot derives a key at it ([`IdentityWallet::key_exchange_key_at`]):
/// the slot carries that wallet's generation, which no caller outside this crate can set, so a
/// slot cannot be built by hand or carried to another wallet, not even one that holds the same
/// identity at the same index.
#[derive(Debug, Clone)]
pub struct KeyExchangeKeySlot {
    /// The identity.
    pub identity_id: Identifier,
    /// Its identity index, the index of the key's derivation path.
    pub identity_index: u32,
    /// The key id the key is registered under: the one after the identity's highest.
    pub key_id: KeyID,
    /// The protocol version the network proved when the slot was taken.
    pub network_version: u32,
    /// The generation of the wallet that gave the slot. Held weakly: a slot keeps no wallet
    /// alive, and the pointer stays unique while the slot lives.
    pub(crate) issuer: Weak<WalletGeneration>,
}

impl PartialEq for KeyExchangeKeySlot {
    fn eq(&self, other: &Self) -> bool {
        self.identity_id == other.identity_id
            && self.identity_index == other.identity_index
            && self.key_id == other.key_id
            && self.network_version == other.network_version
            && Weak::ptr_eq(&self.issuer, &other.issuer)
    }
}

impl Eq for KeyExchangeKeySlot {}

/// The keys a new identity registers and what registering them needs.
#[derive(Debug)]
pub struct NewIdentityKeys {
    /// The keys, in key id order, each with its private key.
    pub keys: Vec<NewIdentityKey>,
    /// The protocol version the keys were decided at: the network's.
    pub network_version: u32,
    /// The credits an asset lock funding an identity create with these keys must hold, by the
    /// estimate at `network_version` (`IdentityCreateTransition::estimated_funding_for_keys`):
    /// the processing floor or the fee, whichever is larger.
    pub funding_minimum_credits: Credits,
}

/// A key of a new identity the host has stored, without its private key, which was wiped once
/// the host took it ([`IdentityWallet::persist_new_identity_keys`]).
#[derive(Debug, Clone)]
pub struct PersistedNewIdentityKey {
    /// The key as the identity registers it.
    pub key: IdentityPublicKey,
    /// The path the wallet derives the key at.
    pub derivation_path: DerivationPath,
}

/// The purpose and security level of the key of the classical set at `key_id`, as
/// [`classical_new_identity_keys`] lists them.
fn classical_new_identity_key_role(key_id: KeyID) -> (Purpose, SecurityLevel) {
    match key_id {
        0 => (Purpose::AUTHENTICATION, SecurityLevel::MASTER),
        1 => (Purpose::AUTHENTICATION, SecurityLevel::CRITICAL),
        2 => (Purpose::AUTHENTICATION, SecurityLevel::HIGH),
        3 => (Purpose::TRANSFER, SecurityLevel::CRITICAL),
        _ => (Purpose::AUTHENTICATION, SecurityLevel::HIGH),
    }
}

/// The secp256k1 key at `key_id` of the identity at `identity_index`, derived from `master` at
/// DIP-9's ECDSA identity path `m/9'/coin'/5'/0'/0'/identity_index'/key_id'`, in the role given.
fn ecdsa_new_identity_key(
    master: &ExtendedPrivKey,
    network: Network,
    identity_index: u32,
    key_id: KeyID,
    purpose: Purpose,
    security_level: SecurityLevel,
    contract_bounds: Option<ContractBounds>,
) -> Result<NewIdentityKey, PlatformWalletError> {
    let derived =
        derive_ecdsa_identity_auth_keypair_from_master(master, network, identity_index, key_id)?;
    Ok(NewIdentityKey {
        key: IdentityPublicKeyV0 {
            id: key_id,
            purpose,
            security_level,
            contract_bounds,
            key_type: KeyType::ECDSA_SECP256K1,
            read_only: false,
            data: derived.public_key.to_vec().into(),
            disabled_at: None,
        }
        .into(),
        private_key: Zeroizing::new(derived.private_key.to_vec()),
        derivation_path: derived.derivation_path,
    })
}

/// The classical keys of the identity at `identity_index` of the wallet whose BIP39 seed is
/// `seed`: `key_count` `ECDSA_SECP256K1` keys at key ids `0..key_count`, each derived at DIP-9's
/// ECDSA identity path `m/9'/coin'/5'/0'/0'/identity_index'/key_id'` and holding the compressed
/// public key, in these roles:
///
/// | key id | purpose        | security level |
/// |--------|----------------|----------------|
/// | 0      | AUTHENTICATION | MASTER         |
/// | 1      | AUTHENTICATION | CRITICAL       |
/// | 2      | AUTHENTICATION | HIGH           |
/// | 3      | TRANSFER       | CRITICAL       |
/// | > 3    | AUTHENTICATION | HIGH           |
///
/// The MASTER key signs the identity create and identity updates. The CRITICAL authentication
/// key signs token transitions (a batch holding one needs a CRITICAL key). The HIGH key signs
/// documents. The TRANSFER key signs credit transfers and withdrawals.
///
/// A new identity registers the first [`CLASSICAL_NEW_IDENTITY_KEY_COUNT`] of them where the
/// network does not admit the SDK's set yet ([`new_identity_keys`]). A `key_count` whose last
/// key would be at a key index of 2^31 or more is refused before any key is derived, so a count
/// up to `u32::MAX` derives and holds nothing. An identity index of 2^31 or more is refused when
/// the first key is derived; a `key_count` of zero derives no key, so it gives no keys and does
/// not check the identity index.
pub fn classical_new_identity_keys(
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
    key_count: u32,
) -> Result<Vec<NewIdentityKey>, PlatformWalletError> {
    if let Some(last_key_index) = key_count.checked_sub(1) {
        ChildIndex::new(last_key_index).map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Invalid key index: {key_count} keys reach key index {last_key_index}, and a \
                 hardened key index is below 2^31: {e}"
            ))
        })?;
    }
    let master = master_key_from_seed(network, seed)?;
    (0..key_count)
        .map(|key_id| {
            let (purpose, security_level) = classical_new_identity_key_role(key_id);
            ecdsa_new_identity_key(
                &master,
                network,
                identity_index,
                key_id,
                purpose,
                security_level,
                None,
            )
        })
        .collect()
}

/// The SDK's keys of a new identity (`derive_new_identity_keys`), with their paths.
fn sdk_new_identity_keys(
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
) -> Result<Vec<NewIdentityKey>, PlatformWalletError> {
    let derived = derive_new_identity_keys(seed, network, identity_index).map_err(|e| {
        PlatformWalletError::InvalidIdentityData(format!(
            "Failed to derive the keys of the new identity at index {identity_index}: {e}"
        ))
    })?;
    derived
        .into_iter()
        .map(|derived| {
            let derivation_path = identity_key_derivation_path(
                network,
                derived.public_key.key_type(),
                identity_index,
                derived.public_key.id(),
            )?;
            Ok(NewIdentityKey {
                key: derived.public_key,
                private_key: derived.private_key,
                derivation_path,
            })
        })
        .collect()
}

/// The keys the identity at `identity_index` of the wallet whose BIP39 seed is `seed` registers
/// when the network runs protocol version `network_version`, each with its private key and path,
/// and the credits an asset lock funding them must hold:
///
/// - the SDK's set (`dash_sdk::platform::identity_keys::derive_new_identity_keys`) when the SDK's
///   admission rule (`check_identity_create_keys`) takes it at `network_version`;
/// - the classical set ([`classical_new_identity_keys`], [`CLASSICAL_NEW_IDENTITY_KEY_COUNT`]
///   keys) when the rule finds the SDK's set not active there yet, once the rule takes the
///   classical set at `network_version`.
///
/// The funding minimum is the estimate for the set at `network_version`
/// (`IdentityCreateTransition::estimated_funding_for_keys`). A host that registers more keys
/// with them (the DashPay pair) needs more: [`new_identity_funding_minimum`] prices that pair,
/// and the registration checks the amount against the keys it is given.
///
/// Any other refusal, a version this build has no tables for included
/// ([`PlatformWalletError::NetworkProtocolVersionUnsupported`]), is returned as the error, as is a
/// derivation that fails (an index of 2^31 or more). Every error is marked as made before anything
/// was dispatched.
pub fn new_identity_keys(
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
    network_version: u32,
) -> Result<NewIdentityKeys, PlatformWalletError> {
    let sdk_keys =
        sdk_new_identity_keys(seed, network, identity_index).map_err(|e| e.before_dispatch())?;
    let keys =
        match check_identity_create_keys(network_version, sdk_keys.iter().map(|key| &key.key)) {
            Ok(()) => sdk_keys,
            Err(IdentityCreateKeysError::NotActive { .. }) => {
                drop(sdk_keys);
                let classical = classical_new_identity_keys(
                    seed,
                    network,
                    identity_index,
                    CLASSICAL_NEW_IDENTITY_KEY_COUNT,
                )
                .map_err(|e| e.before_dispatch())?;
                refuse_keys_the_network_refuses(
                    network_version,
                    classical.iter().map(|key| &key.key),
                )?;
                classical
            }
            Err(refusal) => return Err(identity_create_keys_refusal(refusal)),
        };
    let funding_minimum_credits = funding_minimum_for(&keys, network_version)?;
    Ok(NewIdentityKeys {
        keys,
        network_version,
        funding_minimum_credits,
    })
}

/// The estimate of the credits an asset lock funding an identity create with `keys` must hold at
/// `network_version` (`IdentityCreateTransition::estimated_funding_for_keys`), at default
/// pricing (no user fee increase), refused as made before anything was dispatched when it cannot
/// be worked out. The figure a screen shows; a registration checks its amount against the fee
/// increase it submits with ([`identity_funding_minimum`]).
pub(crate) fn funding_minimum_for(
    keys: &[NewIdentityKey],
    network_version: u32,
) -> Result<Credits, PlatformWalletError> {
    identity_funding_minimum(keys.iter().map(|key| &key.key), network_version, 0)
}

/// The estimate of the credits an asset lock funding an identity create with `keys`, submitted
/// with `user_fee_increase`, must hold at `network_version`
/// (`IdentityCreateTransition::estimated_funding_for_keys`), refused as made before anything was
/// dispatched when it cannot be worked out.
pub(crate) fn identity_funding_minimum<'a>(
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
    network_version: u32,
    user_fee_increase: UserFeeIncrease,
) -> Result<Credits, PlatformWalletError> {
    let platform_version = PlatformVersion::get(network_version).map_err(|_| {
        PlatformWalletError::NetworkProtocolVersionUnsupported {
            network: network_version,
            latest_supported: PlatformVersion::latest().protocol_version,
        }
        .before_dispatch()
    })?;
    IdentityCreateTransition::estimated_funding_for_keys(keys, user_fee_increase, platform_version)
        .map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "could not estimate the credits the identity's keys need: {e}"
            ))
            .before_dispatch()
        })
}

/// [`new_identity_keys`] at the protocol version the network runs as of this call
/// (`Sdk::network_protocol_version_now`, one proved query), then checked against the protocol
/// version `sdk` builds the identity create at: a set the network admits that the SDK's version
/// cannot carry (an SDK pinned below the version that brought the key type) is refused as
/// [`PlatformWalletError::IdentityKeysNeedNewerSdkVersion`], never swapped for a set the network
/// refuses. Refused, as made before anything was dispatched, when the network's version cannot
/// be proved: which keys the network takes is then not known.
pub async fn new_identity_keys_now(
    sdk: &Sdk,
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
) -> Result<NewIdentityKeys, PlatformWalletError> {
    let network_version = network_protocol_version_now(sdk).await?;
    let keys = new_identity_keys(seed, network, identity_index, network_version)?;
    refuse_keys_the_sdk_cannot_build(
        sdk.version().protocol_version,
        network_version,
        keys.keys.iter().map(|key| &key.key),
    )?;
    Ok(keys)
}

/// The credits an asset lock funding a new identity must hold when the network runs protocol
/// version `network_version`: [`NewIdentityKeys::funding_minimum_credits`] of the keys
/// [`new_identity_keys`] decides there, worked out without a wallet's seed (the keys have the
/// same types, roles and sizes whatever seed derives them, and the estimate reads nothing else of
/// them). With `include_dashpay_keys`, the estimate also counts the DashPay pair the hosts
/// register after those keys: an ENCRYPTION and a DECRYPTION secp256k1 key of MEDIUM security
/// level, bound to the DashPay contract's `contactRequest` documents. Errors as
/// [`new_identity_keys`] does, and as an invalid identity when Platform would refuse the set.
///
/// The key a key exchange is written to ([`key_exchange_key`]) is not counted: with the pair
/// the set already holds the six keys an identity create takes (`max_public_keys_in_creation`),
/// so the identity adds that key with an identity update once it exists, paid from its
/// balance.
pub fn new_identity_funding_minimum(
    network: Network,
    include_dashpay_keys: bool,
    network_version: u32,
) -> Result<Credits, PlatformWalletError> {
    let keys = new_identity_keys(&FUNDING_MINIMUM_SEED, network, 0, network_version)?;
    funding_minimum_with_dashpay_keys(keys, network, include_dashpay_keys)
}

/// [`new_identity_funding_minimum`] at the protocol version the network runs as of this call,
/// checked against the version `sdk` builds at, as [`new_identity_keys_now`] checks the keys
/// themselves.
pub async fn new_identity_funding_minimum_now(
    sdk: &Sdk,
    network: Network,
    include_dashpay_keys: bool,
) -> Result<Credits, PlatformWalletError> {
    let keys = new_identity_keys_now(sdk, &FUNDING_MINIMUM_SEED, network, 0).await?;
    funding_minimum_with_dashpay_keys(keys, network, include_dashpay_keys)
}

/// `keys`' funding minimum, or with `include_dashpay_keys` the minimum of `keys` and the DashPay
/// pair the hosts register after them, at the key ids that follow, in the shape they register it
/// (only its types, roles, bounds and sizes count, so it is derived from
/// [`FUNDING_MINIMUM_SEED`]). The set priced is checked to be one an identity create takes at
/// the network's version (`check_identity_create_keys`): a minimum for a set Platform refuses
/// would fund nothing.
fn funding_minimum_with_dashpay_keys(
    keys: NewIdentityKeys,
    network: Network,
    include_dashpay_keys: bool,
) -> Result<Credits, PlatformWalletError> {
    if !include_dashpay_keys {
        return Ok(keys.funding_minimum_credits);
    }
    let first_key_id = keys
        .keys
        .iter()
        .map(|key| key.key.id())
        .max()
        .map_or(0, |last| last.saturating_add(1));
    let master =
        master_key_from_seed(network, &FUNDING_MINIMUM_SEED).map_err(|e| e.before_dispatch())?;
    let bounds = ContractBounds::SingleContractDocumentType {
        id: SystemDataContract::Dashpay.id(),
        document_type_name: DASHPAY_KEYS_DOCUMENT_TYPE.to_string(),
    };
    let mut public_keys: Vec<IdentityPublicKey> =
        keys.keys.into_iter().map(|key| key.key).collect();
    for (purpose, key_id) in [Purpose::ENCRYPTION, Purpose::DECRYPTION]
        .into_iter()
        .zip(first_key_id..)
    {
        let key = ecdsa_new_identity_key(
            &master,
            network,
            0,
            key_id,
            purpose,
            SecurityLevel::MEDIUM,
            Some(bounds.clone()),
        )
        .map_err(|e| e.before_dispatch())?;
        public_keys.push(key.key);
    }
    check_identity_create_keys(keys.network_version, &public_keys)
        .map_err(identity_create_keys_refusal)?;
    identity_funding_minimum(&public_keys, keys.network_version, 0)
}

/// The protocol version the network runs as of this call (`Sdk::network_protocol_version_now`),
/// refused as made before anything was dispatched when it cannot be proved.
async fn network_protocol_version_now(sdk: &Sdk) -> Result<u32, PlatformWalletError> {
    sdk.network_protocol_version_now()
        .await
        .map_err(|e| PlatformWalletError::Sdk(e).before_dispatch())
}

impl IdentityWallet {
    /// [`new_identity_keys_now`] on this wallet's SDK and network: the keys the identity at
    /// `identity_index` registers, derived from the wallet's BIP39 `seed`, at the protocol
    /// version the network proves now.
    ///
    /// `seed` must be this wallet's: the BIP44 account-0 extended public key it derives must be
    /// the one the wallet holds ([`Self::refuse_a_seed_of_another_wallet`]), checked before
    /// anything is derived or asked. Another wallet's seed, which a resolver mapped to the wrong
    /// wallet can give, is refused as [`PlatformWalletError::SeedMismatch`], marked as made
    /// before anything was dispatched.
    pub async fn new_identity_keys_now(
        &self,
        seed: &[u8; 64],
        identity_index: u32,
    ) -> Result<NewIdentityKeys, PlatformWalletError> {
        self.refuse_a_seed_of_another_wallet(seed)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        new_identity_keys_now(&self.sdk, seed, self.sdk.network, identity_index).await
    }

    /// Where the identity `identity_id` of this wallet adds the key a key exchange is written
    /// to ([`key_exchange_key`]), `None` when it does not: the network has no key exchanges
    /// at the protocol version it proves now, or the identity, as the network holds it now,
    /// already holds a key an exchange can be written to, in force now (the SDK's
    /// `key_exchange_recipient_keys`). Reads no seed.
    ///
    /// The identity is read from the network and folded into the wallet's cache
    /// ([`Self::refresh_identity`]) before the slot is chosen, as an identity update does
    /// before it is built: another device may have added a key, or an update that landed
    /// without its confirmation may already have added this one. A slot planned from a stale
    /// cache would be an update that adds a key at an id already taken, which the network
    /// refuses after the fee is charged.
    ///
    /// The slot is the key id after the identity's highest, where the wallet can derive a key
    /// there, at its identity index ([`key_exchange_key_id`]). The key is added with an
    /// identity update and must be registered under that id, since the wallet opens an
    /// exchange with the key at the slot of the id the exchange names.
    ///
    /// The network's version is proved (`Sdk::network_protocol_version_now`), not read from a
    /// contract the context provider serves at the SDK's own version, which a fresh or pinned
    /// SDK may not share with the network. The wallet is checked to be the one this handle was
    /// taken for and to hold the identity, so the answer is about that identity of that wallet,
    /// on every network.
    ///
    /// Errors, each marked as made before anything was dispatched:
    /// [`PlatformWalletError::WalletNotFound`] for a wallet removed or re-created since the
    /// handle was taken, [`PlatformWalletError::IdentityNotFound`] for an identity the wallet
    /// does not hold, [`PlatformWalletError::IdentityIndexNotSet`] for one it holds without an
    /// identity index (where the key is needed), the refresh's error when the identity cannot
    /// be read from the network, and the SDK's error when the network's version cannot be
    /// proved.
    pub async fn key_exchange_key_slot(
        &self,
        identity_id: &Identifier,
    ) -> Result<Option<KeyExchangeKeySlot>, PlatformWalletError> {
        let network_version = network_protocol_version_now(&self.sdk).await?;
        let has_key_exchanges = network_has_key_exchanges_at(network_version)?;
        let identity_index = {
            let wm = self.wallet_manager.read().await;
            self.current_wallet_info(&wm)
                .map_err(PlatformWalletError::before_dispatch)?
                .identity_manager
                .managed_identity(identity_id)
                .ok_or_else(|| {
                    PlatformWalletError::IdentityNotFound(*identity_id).before_dispatch()
                })?
                .identity_index
        };
        if !has_key_exchanges {
            return Ok(None);
        }
        let identity = self
            .refresh_identity(identity_id)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        // Judged at this device's clock: a provisioning decision, not a check of an entry,
        // which the SDK judges at the entry's proved append time instead
        if key_exchange_recipient_keys(&identity, now_ms())
            .next()
            .is_some()
        {
            return Ok(None);
        }
        let identity_index = identity_index.ok_or_else(|| {
            PlatformWalletError::IdentityIndexNotSet(*identity_id).before_dispatch()
        })?;
        let key_id = key_exchange_key_id(&identity).ok_or_else(|| {
            PlatformWalletError::KeyDerivation(format!(
                "identity {identity_id} has no key id left the wallet can derive the key a key \
                 exchange is written to at"
            ))
            .before_dispatch()
        })?;
        Ok(Some(KeyExchangeKeySlot {
            identity_id: *identity_id,
            identity_index,
            key_id,
            network_version,
            issuer: Arc::downgrade(&self.generation),
        }))
    }

    /// Refuses unless this SDK can build the identity update that adds the key a key exchange
    /// is written to at `slot`: an SDK pinned below the protocol version that brought the key
    /// type is refused ([`PlatformWalletError::IdentityKeysNeedNewerSdkVersion`]). Reads no
    /// seed, so a host asks this before it unlocks the mnemonic: the pin is then what has to
    /// change, not the unlock. The rule is the one every new key is held to
    /// (`refuse_keys_the_sdk_cannot_build`), applied to a key of the type, role and bounds the
    /// slot takes. Its bytes are left empty: the rule reads the key's type and bounds, not its
    /// data, so nothing is derived.
    pub fn refuse_if_sdk_cannot_add_key_exchange_key(
        &self,
        slot: &KeyExchangeKeySlot,
    ) -> Result<(), PlatformWalletError> {
        refuse_keys_the_sdk_cannot_build(
            self.sdk.version().protocol_version,
            slot.network_version,
            [&key_exchange_public_key(slot.key_id, Vec::new())],
        )
    }

    /// The key a key exchange is written to, derived at `slot` ([`Self::key_exchange_key_slot`])
    /// from the wallet's BIP39 `seed`, for the host to add to the identity with an identity
    /// update.
    ///
    /// The slot must be one this wallet gave: the wallet must hold `slot.identity_id` at
    /// `slot.identity_index`, or the key would be derived where the identity's wallet does not
    /// look for it ([`PlatformWalletError::IdentityNotFound`], or
    /// [`PlatformWalletError::KeyDerivation`] for another index). `seed` must be this wallet's,
    /// as for [`Self::new_identity_keys_now`]. An SDK pinned below the protocol version that
    /// brought the key type is refused before the seed is read
    /// ([`Self::refuse_if_sdk_cannot_add_key_exchange_key`]). A wallet removed or re-created
    /// since the handle was taken is refused as
    /// [`PlatformWalletError::WalletRemovedBeforeKeysStored`]. Every error is marked as made
    /// before anything was dispatched.
    pub async fn key_exchange_key_at(
        &self,
        seed: &[u8; 64],
        slot: &KeyExchangeKeySlot,
    ) -> Result<NewIdentityKey, PlatformWalletError> {
        if !Weak::ptr_eq(&slot.issuer, &Arc::downgrade(&self.generation)) {
            return Err(PlatformWalletError::KeyDerivation(format!(
                "the slot for identity {} was given by another wallet: only the wallet that \
                 gave it derives the key there",
                slot.identity_id
            ))
            .before_dispatch());
        }
        {
            let wm = self.wallet_manager.read().await;
            let held_index = self
                .current_wallet_info(&wm)
                .map_err(PlatformWalletError::before_dispatch)?
                .identity_manager
                .managed_identity(&slot.identity_id)
                .ok_or_else(|| {
                    PlatformWalletError::IdentityNotFound(slot.identity_id).before_dispatch()
                })?
                .identity_index;
            if held_index != Some(slot.identity_index) {
                return Err(PlatformWalletError::KeyDerivation(format!(
                    "the slot is for identity {} at identity index {}, which this wallet holds \
                     at {held_index:?}: it was taken from another wallet",
                    slot.identity_id, slot.identity_index
                ))
                .before_dispatch());
            }
        }
        self.refuse_if_sdk_cannot_add_key_exchange_key(slot)?;
        self.refuse_a_seed_of_another_wallet(seed)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let key = key_exchange_key(seed, self.sdk.network, slot.identity_index, slot.key_id)
            .map_err(PlatformWalletError::before_dispatch)?;
        self.refuse_if_wallet_replaced()
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        Ok(key)
    }

    /// Whether the identity `identity_id` of this wallet has yet to add the key a key exchange
    /// is written to: [`Self::key_exchange_key_slot`] gives a slot. Until it adds one with an
    /// identity update, no identity can write a key exchange to it there. Opening the
    /// exchanges it wrote needs no such key. Errors as [`Self::key_exchange_key_slot`] does.
    pub async fn identity_needs_key_exchange_key(
        &self,
        identity_id: &Identifier,
    ) -> Result<bool, PlatformWalletError> {
        Ok(self.key_exchange_key_slot(identity_id).await?.is_some())
    }

    /// [`new_identity_funding_minimum_now`] on this wallet's SDK and network: the credits an
    /// asset lock funding a new identity of this wallet must hold, with the DashPay keys the
    /// host registers when `include_dashpay_keys`, for a screen to show before any key is
    /// derived. Needs no seed.
    pub async fn new_identity_funding_minimum_now(
        &self,
        include_dashpay_keys: bool,
    ) -> Result<Credits, PlatformWalletError> {
        new_identity_funding_minimum_now(&self.sdk, self.sdk.network, include_dashpay_keys).await
    }

    /// Hands each of `keys`, in order, to `persist`, the host's store for a key's private key,
    /// while this handle's wallet is still the one the wallet manager holds, and returns each
    /// key without its private key, which is wiped as soon as `persist` returns.
    ///
    /// Before each key the wallet is checked ([`Self::refuse_if_wallet_replaced`]): once it was
    /// removed, or re-created under its id, since this handle was taken, no further key is
    /// handed over and [`PlatformWalletError::WalletRemovedBeforeKeysStored`] is returned. The
    /// wallet's lifecycle gate is held, shared, for the whole loop, so a removal that starts
    /// while it runs waits for it to end; `persist` must therefore return in bounded time (a
    /// Keychain or Keystore write). A failure `persist` returns ends the loop with it. Keys
    /// handed over before a refusal or a failure stay where `persist` put them; the rest are
    /// wiped.
    ///
    /// `persist` runs on the thread that polls this future, so a host whose store must be
    /// called on its own thread blocks on this future there.
    pub async fn persist_new_identity_keys(
        &self,
        keys: Vec<NewIdentityKey>,
        mut persist: impl FnMut(&NewIdentityKey) -> Result<(), PlatformWalletError>,
    ) -> Result<Vec<PersistedNewIdentityKey>, PlatformWalletError> {
        let _gate = self.generation.payment_guard().await;
        let mut persisted = Vec::with_capacity(keys.len());
        for key in keys {
            self.refuse_if_wallet_replaced().await?;
            persist(&key)?;
            let NewIdentityKey {
                key,
                private_key,
                derivation_path,
            } = key;
            drop(private_key);
            persisted.push(PersistedNewIdentityKey {
                key,
                derivation_path,
            });
        }
        Ok(persisted)
    }

    /// Refuses, as [`PlatformWalletError::WalletRemovedBeforeKeysStored`], once this handle's
    /// wallet is no longer the one the wallet manager holds: it was removed, or re-created under
    /// its id, since the handle was taken. For a caller about to hand a new identity's keys to
    /// the host's store, which must not receive the keys of a wallet that is gone.
    pub async fn refuse_if_wallet_replaced(&self) -> Result<(), PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        self.current_wallet_info(&wm).map(|_| ()).map_err(|_| {
            PlatformWalletError::WalletRemovedBeforeKeysStored(hex::encode(self.wallet_id))
        })
    }
}

/// Produces the wallet's BIP39 seed on demand, for a registration to check the keys of the
/// identity Platform accepted against the keys the wallet derives at their slots: a key of a type
/// not stamped with a derivation breadcrumb by type alone (`ML_DSA_65` among them) takes one only
/// when it is the key the wallet derives there. It is called once Platform accepted, and only
/// when such a key was registered, so a registration that needs none never reads the seed. A seed
/// that is not this wallet's is not used, as if none was given. The seed is wiped when the
/// registration drops it.
pub type IdentityKeySeedResolver<'a> =
    &'a (dyn Fn() -> Result<Zeroizing<[u8; 64]>, PlatformWalletError> + Send + Sync);

/// Whether a key of `key_type` takes its derivation breadcrumb at registration only once the
/// wallet derived the key of its type at the key's slot and found it equal: a type the wallet
/// derives ([`identity_key_derivation`]) that is not stamped by type alone
/// ([`takes_a_derivation_breadcrumb`], the secp256k1 family). `ML_DSA_65` and the other types of
/// the hardened tree and the P-384 tree.
fn takes_a_breadcrumb_once_checked(key_type: KeyType) -> bool {
    identity_key_derivation(key_type).is_some() && !takes_a_derivation_breadcrumb(key_type)
}

/// The ids of the keys among `keys` that take their derivation breadcrumb only once checked
/// ([`takes_a_breadcrumb_once_checked`]) and that the wallet whose BIP39 seed is `seed` derives at
/// `(identity_index, key_id)` (`derive_identity_key_from_seed_for_key`, the rule the hosts check
/// a key's private key with). A key the derived one is not, and a key the check cannot decide or
/// derive (a key id of 2^31 or more), are left out and logged under `flow`; no key material is
/// logged.
pub(crate) fn seed_verified_key_ids<'a>(
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
    flow: &str,
) -> BTreeSet<KeyID> {
    keys.into_iter()
        .filter(|key| takes_a_breadcrumb_once_checked(key.key_type()))
        .filter_map(|key| {
            match derive_identity_key_from_seed_for_key(
                seed,
                network,
                key.key_type(),
                identity_index,
                key.id(),
                key.data().as_slice(),
            ) {
                Ok(Some(_)) => Some(key.id()),
                Ok(None) => {
                    tracing::warn!(
                        flow,
                        identity_index,
                        key_id = key.id(),
                        key_type = %key.key_type(),
                        "the new identity's key is not the key the wallet derives at its slot; \
                         it is stored without a derivation breadcrumb"
                    );
                    None
                }
                Err(e) => {
                    tracing::warn!(
                        flow,
                        identity_index,
                        key_id = key.id(),
                        key_type = %key.key_type(),
                        error = %e,
                        "could not check the new identity's key against the wallet's seed; it \
                         is stored without a derivation breadcrumb"
                    );
                    None
                }
            }
        })
        .collect()
}

impl IdentityWallet {
    /// [`seed_verified_key_ids`] on this wallet's network with the seed `key_seed` produces,
    /// asked for only when one of `keys` needs the check, and used only once it is shown to be
    /// this wallet's ([`Self::refuse_a_seed_of_another_wallet`]): a resolver mapped to the wrong
    /// wallet gives another wallet's seed, which may well derive the keys registered, and would
    /// stamp them with breadcrumbs this wallet cannot derive from. With no `key_seed`, one that
    /// fails, or one not shown to be this wallet's (each logged under `flow`), no key is
    /// checked: the keys that need the check take no breadcrumb.
    pub(crate) async fn seed_verified_key_ids_from<'a>(
        &self,
        key_seed: Option<IdentityKeySeedResolver<'_>>,
        identity_index: u32,
        keys: impl IntoIterator<Item = &'a IdentityPublicKey> + Clone,
        flow: &str,
    ) -> BTreeSet<KeyID> {
        let Some(resolve_seed) = key_seed else {
            return BTreeSet::new();
        };
        if !keys
            .clone()
            .into_iter()
            .any(|key| takes_a_breadcrumb_once_checked(key.key_type()))
        {
            return BTreeSet::new();
        }
        let seed = match resolve_seed() {
            Ok(seed) => seed,
            Err(e) => {
                tracing::warn!(
                    flow,
                    identity_index,
                    error = %e,
                    "could not read the wallet's seed to check the new identity's keys; the keys \
                     that need the check are stored without a derivation breadcrumb"
                );
                return BTreeSet::new();
            }
        };
        if let Err(e) = self.refuse_a_seed_of_another_wallet(&seed).await {
            tracing::warn!(
                flow,
                identity_index,
                error = %e,
                "the seed given to check the new identity's keys is not shown to be this \
                 wallet's; the keys that need the check are stored without a derivation \
                 breadcrumb"
            );
            return BTreeSet::new();
        }
        seed_verified_key_ids(&seed, self.sdk.network, identity_index, keys, flow)
    }
}

#[cfg(test)]
mod tests;
