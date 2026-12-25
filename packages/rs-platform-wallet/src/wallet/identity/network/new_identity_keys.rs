//! The keys a new identity of the wallet registers, as the protocol version the network runs
//! admits them, the credits an identity create carrying them needs, and the check that gives a
//! registered key its derivation breadcrumb when its type alone does not.

use crate::WalletResult;
use std::collections::BTreeSet;
use std::sync::{Arc, Weak};

use dash_sdk::platform::identity_keys::{
    check_identity_create_keys, derive_key_exchange_recipient_key, derive_key_exchange_signing_key,
    derive_new_identity_keys, IdentityCreateKeysError, IdentityKeyWithPrivateKey,
};
use dash_sdk::platform::key_exchange::{
    key_exchange_initiator_keys, key_exchange_recipient_keys, key_exchange_recipient_public_key,
    key_exchange_signing_public_key,
};
use dash_sdk::platform::Fetch;
use dash_sdk::Sdk;
use dashcore::OutPoint;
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
use crate::wallet::identity::types::dashpay::contact_request::ContactRequest;

use super::contact_requests::{
    select_own_encryption_key, select_recipient_key_index, ContactRequestRoute,
    CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
};
use super::identity_handle::{
    derive_ecdsa_identity_auth_keypair_from_master, derive_identity_key_from_seed_for_key,
    identity_key_derivation_path, master_key_from_seed, IdentityWallet,
};
use super::key_admission::{
    identity_create_keys_refusal, network_has_key_exchanges_at, refuse_keys_the_network_refuses,
    refuse_keys_the_sdk_cannot_build, DASHPAY_KEYS_DOCUMENT_TYPE,
};
use super::private_contact_requests::PRIVATE_RECIPIENT_LOOKUP;
use super::update::refuse_added_keys_the_network_refuses;

/// How many keys the classical set of a new identity holds ([`classical_new_identity_keys`]).
pub const CLASSICAL_NEW_IDENTITY_KEY_COUNT: u32 = 4;

/// The key the identity at `identity_index` of the wallet whose BIP39 seed is `seed` holds so
/// that key exchanges can be written to it (`keyExchange` entries of the key exchange system
/// contract, protocol version 16), at key id `key_id`, with its private key and path: the SDK's
/// `key_exchange_recipient_public_key`, an `ML_KEM_768_ECDH_P384` DECRYPTION key of MEDIUM
/// level bound to the `keyExchange` type, derived at the slot of its key id
/// ([`identity_key_derivation_path`]).
///
/// It is the key another identity encapsulates a key exchange to: a private entry of the key
/// exchange contract, whose sender the recipient learns only by opening it. Without it, an
/// identity still opens the exchanges it wrote, through its recovery secret, and nobody can
/// write one to it.
///
/// A new identity registers it where the network has the key exchange contract
/// ([`new_identity_keys`]); an identity created before adds it with an identity update
/// ([`IdentityWallet::key_exchange_key_slot`], [`IdentityWallet::key_exchange_keys_at`]). The
/// wallet opens an exchange with the key at the slot of the key id its envelope names
/// (`KeyExchangeCryptoProvider::key_exchange_decapsulate`), so the key must be registered under
/// the `key_id` it was derived for.
pub fn key_exchange_key(
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
    key_id: KeyID,
) -> Result<NewIdentityKey, PlatformWalletError> {
    let derived = derive_key_exchange_recipient_key(seed, network, identity_index, key_id)
        .map_err(|e| sdk_derivation_error(identity_index, e))?;
    with_derivation_path(derived, network, identity_index)
}

/// The key the identity at `identity_index` of the wallet whose BIP39 seed is `seed` signs the
/// key exchanges it writes with, at key id `key_id`, with its private key and path: the SDK's
/// `key_exchange_signing_public_key`, an `ECDSA_P384` AUTHENTICATION key of MEDIUM level
/// bound to the `keyExchange` type, derived at the slot of its key id in the Dash P-384 tree. Bound so, it signs
/// no state transition (Platform refuses it on every one), only the exchanges, whose signature
/// is inside the encrypted entry.
///
/// A new identity registers it where the network has the key exchange contract
/// ([`new_identity_keys`]); an identity created before adds it with an identity update, which
/// carries its proof of possession, as [`key_exchange_key`] is added.
pub fn key_exchange_signing_key(
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
    key_id: KeyID,
) -> Result<NewIdentityKey, PlatformWalletError> {
    let derived = derive_key_exchange_signing_key(seed, network, identity_index, key_id)
        .map_err(|e| sdk_derivation_error(identity_index, e))?;
    with_derivation_path(derived, network, identity_index)
}

/// `derived`, a key the SDK derived for the identity at `identity_index`, with the path the
/// wallet derives it at.
fn with_derivation_path(
    derived: IdentityKeyWithPrivateKey,
    network: Network,
    identity_index: u32,
) -> Result<NewIdentityKey, PlatformWalletError> {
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
}

/// The wallet's error for an SDK derivation of a key of the identity at `identity_index` that
/// failed.
fn sdk_derivation_error(identity_index: u32, error: dash_sdk::Error) -> PlatformWalletError {
    PlatformWalletError::InvalidIdentityData(format!(
        "Failed to derive the keys of the identity at index {identity_index}: {error}"
    ))
}

/// The key ids the wallet derives an identity key at: hardened child indices, below 2^31
/// (`identity_key_derivation_path`).
const DERIVABLE_KEY_IDS: KeyID = 1 << 31;

/// The key ids `count` keys added to `identity` take, in order: each the one after the highest
/// taken so far, where the wallet can derive a key there, and otherwise the lowest id below
/// [`DERIVABLE_KEY_IDS`] not taken. `None` when fewer than `count` are free. The one picker for
/// the keys the wallet adds to an identity it holds: the keys for key exchanges
/// ([`IdentityWallet::key_exchange_key_slot`]) and the classical DashPay pair
/// ([`IdentityWallet::classical_dashpay_key_slot`]).
fn added_key_ids(identity: &Identity, count: usize) -> Option<Vec<KeyID>> {
    let mut taken: BTreeSet<KeyID> = identity.public_keys().keys().copied().collect();
    (0..count)
        .map(|_| {
            let next = match taken.last().map_or(Some(0), |last| last.checked_add(1)) {
                Some(next) if next < DERIVABLE_KEY_IDS => Some(next),
                _ => (0..DERIVABLE_KEY_IDS).find(|key_id| !taken.contains(key_id)),
            }?;
            taken.insert(next);
            Some(next)
        })
        .collect()
}

const FUNDING_MINIMUM_SEED: [u8; 64] = [0; 64];

/// A key a new identity registers, with its private key and the path the wallet derives it at.
pub struct NewIdentityKey {
    /// The key as the identity registers it, with its key id, purpose and security level.
    pub key: IdentityPublicKey,
    /// Its private key, in the form dpp signs with (`KeyType::private_key_size`): the 32 byte
    /// scalar of a secp256k1 key, the 32 byte seed of an `ML_DSA_65` or `ML_DSA_44` key, the 80
    /// byte seed and scalar of an `ML_DSA_65_ECDSA_P384` key, the 48 byte scalar of an
    /// `ECDSA_P384` key.
    pub private_key: Zeroizing<Vec<u8>>,
    /// The path the wallet derives the key at, for its type ([`identity_key_derivation_path`]):
    /// DIP-9's ECDSA identity path for a secp256k1 key, the hardened or P-384 tree's path of its
    /// type for a post-quantum key.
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

/// Where an identity of the wallet adds the keys it lacks for key exchanges
/// ([`IdentityWallet::key_exchange_key_slot`]): the key an exchange is written to
/// ([`key_exchange_key`]), the key that signs the exchanges it writes
/// ([`key_exchange_signing_key`]), or both, in one identity update. At least one is lacking.
///
/// Only the wallet that gave a slot derives keys at it ([`IdentityWallet::key_exchange_keys_at`]):
/// the slot carries that wallet's generation, which no caller outside this crate can set, so a
/// slot cannot be built by hand or carried to another wallet, not even one that holds the same
/// identity at the same index.
#[derive(Debug, Clone)]
pub struct KeyExchangeKeySlot {
    /// The identity.
    pub identity_id: Identifier,
    /// Its identity index, the index of the keys' derivation paths.
    pub identity_index: u32,
    /// The key id the key an exchange is written to is registered under, when the identity
    /// lacks one: the one after the identity's highest.
    pub recipient_key_id: Option<KeyID>,
    /// The key id the key that signs exchanges is registered under, when the identity lacks
    /// one: the one after the recipient key's, or after the identity's highest.
    pub signing_key_id: Option<KeyID>,
    /// The protocol version the network proved when the slot was taken.
    pub network_version: u32,
    /// The generation of the wallet that gave the slot. Held weakly: a slot keeps no wallet
    /// alive, and the pointer stays unique while the slot lives.
    pub(crate) issuer: Weak<WalletGeneration>,
}

impl KeyExchangeKeySlot {
    /// The keys the slot adds, with empty data, in key id order: their types, roles and
    /// bounds, which is what the SDK pin check reads.
    fn roles(&self) -> Vec<IdentityPublicKey> {
        self.recipient_key_id
            .map(|key_id| key_exchange_recipient_public_key(key_id, Vec::new()))
            .into_iter()
            .chain(
                self.signing_key_id
                    .map(|key_id| key_exchange_signing_public_key(key_id, Vec::new())),
            )
            .collect()
    }
}

impl PartialEq for KeyExchangeKeySlot {
    fn eq(&self, other: &Self) -> bool {
        self.identity_id == other.identity_id
            && self.identity_index == other.identity_index
            && self.recipient_key_id == other.recipient_key_id
            && self.signing_key_id == other.signing_key_id
            && self.network_version == other.network_version
            && Weak::ptr_eq(&self.issuer, &other.issuer)
    }
}

impl Eq for KeyExchangeKeySlot {}

/// Where an identity of the wallet adds the classical DashPay keys it lacks
/// ([`IdentityWallet::classical_dashpay_key_slot`]): the key it encrypts the contact requests it
/// sends with, the key requests are encrypted to, or both, in one identity update. At least one
/// is lacking. They are the pair an identity created before protocol version 16 registers at
/// creation ([`classical_dashpay_key`]). From 16 the keys of a new identity fill its create
/// (`max_public_keys_in_creation`), so the pair comes by identity update, which Platform still
/// admits.
///
/// Only the wallet that gave a slot derives keys at it
/// ([`IdentityWallet::classical_dashpay_keys_at`]), as for a [`KeyExchangeKeySlot`].
#[derive(Debug, Clone)]
pub struct ClassicalDashPayKeySlot {
    /// The identity.
    pub identity_id: Identifier,
    /// Its identity index, the index of the keys' derivation paths.
    pub identity_index: u32,
    /// The key id the ENCRYPTION key is registered under, when the identity lacks one: the one
    /// after the identity's highest.
    pub encryption_key_id: Option<KeyID>,
    /// The key id the DECRYPTION key is registered under, when the identity lacks one: the one
    /// after the ENCRYPTION key's, or after the identity's highest.
    pub decryption_key_id: Option<KeyID>,
    /// The protocol version the network proved when the slot was taken.
    pub network_version: u32,
    /// The generation of the wallet that gave the slot. Held weakly: a slot keeps no wallet
    /// alive, and the pointer stays unique while the slot lives.
    pub(crate) issuer: Weak<WalletGeneration>,
}

impl ClassicalDashPayKeySlot {
    /// The purposes and key ids of the keys the slot adds, in key id order.
    fn purposes(&self) -> impl Iterator<Item = (Purpose, KeyID)> {
        self.encryption_key_id
            .map(|key_id| (Purpose::ENCRYPTION, key_id))
            .into_iter()
            .chain(
                self.decryption_key_id
                    .map(|key_id| (Purpose::DECRYPTION, key_id)),
            )
    }
}

impl PartialEq for ClassicalDashPayKeySlot {
    fn eq(&self, other: &Self) -> bool {
        self.identity_id == other.identity_id
            && self.identity_index == other.identity_index
            && self.encryption_key_id == other.encryption_key_id
            && self.decryption_key_id == other.decryption_key_id
            && self.network_version == other.network_version
            && Weak::ptr_eq(&self.issuer, &other.issuer)
    }
}

impl Eq for ClassicalDashPayKeySlot {}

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

impl NewIdentityKeys {
    /// Whether a new identity created with these keys may also register the classical DashPay
    /// pair, at the protocol version they were decided at
    /// ([`new_identity_takes_classical_dashpay_keys`]).
    pub fn takes_classical_dashpay_keys(&self) -> Result<bool, PlatformWalletError> {
        new_identity_takes_classical_dashpay_keys(self.network_version)
    }
}

/// Whether a new identity, created when the network runs protocol version `network_version`,
/// may register the classical DashPay pair (an ENCRYPTION and a DECRYPTION secp256k1 key bound
/// to DashPay's `contactRequest` documents) after its keys: `true` where the network has no key
/// exchange contract, `false` where it has, as every create refuses the pair there
/// ([`PlatformWalletError::NewIdentityClassicalDashPayKeys`]): the identity adds it after the
/// create, by identity update ([`IdentityWallet::classical_dashpay_key_slot`]). The one rule, decided here and by
/// the refusal alike ([`network_has_key_exchanges_at`]): a host asks this, through
/// [`IdentityWallet::new_identity_takes_classical_dashpay_keys_now`] or
/// [`NewIdentityKeys::takes_classical_dashpay_keys`], and never infers it from the keys or the
/// funding minimum. A version this build has no tables for is refused, marked as made before
/// anything was dispatched.
pub fn new_identity_takes_classical_dashpay_keys(
    network_version: u32,
) -> Result<bool, PlatformWalletError> {
    Ok(!network_has_key_exchanges_at(network_version)?)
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

fn classical_new_identity_key_role(key_id: KeyID) -> (Purpose, SecurityLevel) {
    match key_id {
        0 => (Purpose::AUTHENTICATION, SecurityLevel::MASTER),
        1 => (Purpose::AUTHENTICATION, SecurityLevel::CRITICAL),
        2 => (Purpose::AUTHENTICATION, SecurityLevel::HIGH),
        3 => (Purpose::TRANSFER, SecurityLevel::CRITICAL),
        _ => (Purpose::AUTHENTICATION, SecurityLevel::HIGH),
    }
}

/// One of the classical DashPay pair as an identity registers it, at `key_id` with `data`: an
/// `ECDSA_SECP256K1` key of `purpose` (ENCRYPTION or DECRYPTION) and MEDIUM security level,
/// bound to the DashPay contract's `contactRequest` documents
/// ([`DASHPAY_KEYS_DOCUMENT_TYPE`]). The one shape of the pair, whether a new identity registers
/// it ([`append_classical_dashpay_keys`]) or an identity adds it later
/// ([`IdentityWallet::classical_dashpay_keys_at`]).
fn classical_dashpay_public_key(
    key_id: KeyID,
    purpose: Purpose,
    data: Vec<u8>,
) -> IdentityPublicKey {
    IdentityPublicKeyV0 {
        id: key_id,
        purpose,
        security_level: SecurityLevel::MEDIUM,
        contract_bounds: Some(ContractBounds::SingleContractDocumentType {
            id: SystemDataContract::Dashpay.id(),
            document_type_name: DASHPAY_KEYS_DOCUMENT_TYPE.to_string(),
        }),
        key_type: KeyType::ECDSA_SECP256K1,
        read_only: false,
        data: data.into(),
        disabled_at: None,
    }
    .into()
}

/// One of the classical DashPay pair of the identity at `identity_index`
/// ([`classical_dashpay_public_key`]), at `key_id`, with its private key and path: derived from
/// `master` at DIP-9's ECDSA identity path `m/9'/coin'/5'/0'/0'/identity_index'/key_id'`, the
/// path the wallet derives a contact request's key agreement at for that key id.
fn classical_dashpay_key(
    master: &ExtendedPrivKey,
    network: Network,
    identity_index: u32,
    key_id: KeyID,
    purpose: Purpose,
) -> WalletResult<NewIdentityKey> {
    let derived =
        derive_ecdsa_identity_auth_keypair_from_master(master, network, identity_index, key_id)?;
    Ok(NewIdentityKey {
        key: classical_dashpay_public_key(key_id, purpose, derived.public_key.to_vec()),
        private_key: Zeroizing::new(derived.private_key.to_vec()),
        derivation_path: derived.derivation_path,
    })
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
) -> WalletResult<NewIdentityKey> {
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
) -> WalletResult<Vec<NewIdentityKey>> {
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

fn sdk_new_identity_keys(
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
    platform_version: &PlatformVersion,
) -> WalletResult<Vec<NewIdentityKey>> {
    derive_new_identity_keys(seed, network, identity_index, platform_version)
        .map_err(|e| sdk_derivation_error(identity_index, e))?
        .into_iter()
        .map(|derived| with_derivation_path(derived, network, identity_index))
        .collect()
}

/// The keys the identity at `identity_index` of the wallet whose BIP39 seed is `seed` registers
/// when the network runs protocol version `network_version`, each with its private key and path,
/// and the credits an asset lock funding them must hold:
///
/// - the SDK's set at `network_version` (`dash_sdk::platform::identity_keys::derive_new_identity_keys`)
///   when the SDK's admission rule (`check_identity_create_keys`) takes it there. Where the
///   network has the key exchange contract, the SDK's set ends with the two keys an identity
///   holds for key exchanges, at the next two key ids: the key an exchange is written to
///   ([`key_exchange_key`]) and the key that signs exchanges ([`key_exchange_signing_key`]).
///   The six keys fill an identity create (`max_public_keys_in_creation`);
/// - the classical set ([`classical_new_identity_keys`], [`CLASSICAL_NEW_IDENTITY_KEY_COUNT`]
///   keys) when the rule finds the SDK's set not active there yet, once the rule takes the
///   classical set at `network_version`.
///
/// The funding minimum is the estimate for the set at `network_version`
/// (`IdentityCreateTransition::estimated_funding_for_keys`). Where the network has no key
/// exchange contract yet, a host may register the classical DashPay pair with them, which
/// needs more: [`new_identity_funding_minimum`] prices that pair, and the registration checks
/// the amount against the keys it is given. Where it has the contract, a new identity
/// registers no pair: every create refuses it
/// (`key_admission::refuse_classical_dashpay_keys`), and the identity adds the pair afterwards
/// by identity update ([`IdentityWallet::classical_dashpay_key_slot`]).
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
) -> WalletResult<NewIdentityKeys> {
    let platform_version = PlatformVersion::get(network_version).map_err(|_| {
        PlatformWalletError::NetworkProtocolVersionUnsupported {
            network: network_version,
            latest_supported: PlatformVersion::latest().protocol_version,
        }
        .before_dispatch()
    })?;
    let sdk_keys = sdk_new_identity_keys(seed, network, identity_index, platform_version)
        .map_err(|e| e.before_dispatch())?;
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
) -> WalletResult<Credits> {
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
) -> WalletResult<Credits> {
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
) -> WalletResult<NewIdentityKeys> {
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
/// them). With `include_dashpay_keys`, where the network has no key exchange contract yet
/// (before protocol version 16), the estimate also counts the classical DashPay pair a host may
/// register after those keys: an ENCRYPTION and a DECRYPTION secp256k1 key of MEDIUM security
/// level, bound to the DashPay contract's `contactRequest` documents. Where the network has
/// the contract, `include_dashpay_keys` adds nothing: a new identity registers no pair there,
/// and every create refuses it (`key_admission::refuse_classical_dashpay_keys`). Errors as
/// [`new_identity_keys`] does, and as an invalid identity when Platform would refuse the set.
///
/// Where the network has the key exchange contract the two keys a new identity holds for key
/// exchanges are among the keys [`new_identity_keys`] decides, so the minimum counts them.
pub fn new_identity_funding_minimum(
    network: Network,
    include_dashpay_keys: bool,
    network_version: u32,
) -> WalletResult<Credits> {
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
) -> WalletResult<Credits> {
    let keys = new_identity_keys_now(sdk, &FUNDING_MINIMUM_SEED, network, 0).await?;
    funding_minimum_with_dashpay_keys(keys, network, include_dashpay_keys)
}

fn funding_minimum_with_dashpay_keys(
    keys: NewIdentityKeys,
    network: Network,
    include_dashpay_keys: bool,
) -> WalletResult<Credits> {
    if !include_dashpay_keys {
        return Ok(keys.funding_minimum_credits);
    }
    let (keys, _) = append_classical_dashpay_keys(&FUNDING_MINIMUM_SEED, network, 0, keys)?;
    Ok(keys.funding_minimum_credits)
}

/// `keys`, the keys [`new_identity_keys`] decided for the identity at `identity_index` of the
/// wallet whose BIP39 seed is `seed`, followed by the classical DashPay pair where the network
/// takes it at the version they were decided at ([`new_identity_takes_classical_dashpay_keys`]),
/// with the funding minimum worked out again for the whole set; `keys` unchanged where it does
/// not. The second value says whether the pair was added.
///
/// The pair is an ENCRYPTION and a DECRYPTION secp256k1 key of MEDIUM security level, bound to
/// the DashPay contract's `contactRequest` documents, at the two key ids after the highest of
/// `keys`, each derived at DIP-9's ECDSA identity path
/// `m/9'/coin'/5'/0'/0'/identity_index'/key_id'`. The whole set is checked against the network's
/// rule before the minimum is worked out. Every error is marked as made before anything was
/// dispatched.
pub(crate) fn append_classical_dashpay_keys(
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
    keys: NewIdentityKeys,
) -> WalletResult<(NewIdentityKeys, bool)> {
    if !keys
        .takes_classical_dashpay_keys()
        .map_err(PlatformWalletError::before_dispatch)?
    {
        return Ok((keys, false));
    }
    let NewIdentityKeys {
        keys: mut all,
        network_version,
        ..
    } = keys;
    let first_key_id = all
        .iter()
        .map(|key| key.key.id())
        .max()
        .map_or(0, |last| last.saturating_add(1));
    let master = master_key_from_seed(network, seed).map_err(|e| e.before_dispatch())?;
    for (purpose, key_id) in [Purpose::ENCRYPTION, Purpose::DECRYPTION]
        .into_iter()
        .zip(first_key_id..)
    {
        all.push(
            classical_dashpay_key(&master, network, identity_index, key_id, purpose)
                .map_err(|e| e.before_dispatch())?,
        );
    }
    check_identity_create_keys(network_version, all.iter().map(|key| &key.key))
        .map_err(|e| identity_create_keys_refusal(e).before_dispatch())?;
    let funding_minimum_credits = funding_minimum_for(&all, network_version)?;
    Ok((
        NewIdentityKeys {
            keys: all,
            network_version,
            funding_minimum_credits,
        },
        true,
    ))
}

pub(crate) async fn network_protocol_version_now(sdk: &Sdk) -> WalletResult<u32> {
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
    ) -> WalletResult<NewIdentityKeys> {
        self.refuse_a_seed_of_another_wallet(seed)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        new_identity_keys_now(&self.core.sdk, seed, self.core.sdk.network, identity_index).await
    }

    /// Where the identity `identity_id` of this wallet adds the keys it lacks for key
    /// exchanges ([`KeyExchangeKeySlot`]), `None` when it lacks none: the network has no key
    /// exchanges at the protocol version it proves now, or the identity, as the network holds it
    /// now, already holds a key an exchange can be written to (the SDK's
    /// `key_exchange_recipient_keys`) and a key that can sign one (`key_exchange_initiator_keys`),
    /// each in force now. Reads no seed.
    ///
    /// The identity is read from the network and folded into the wallet's cache
    /// ([`Self::refresh_identity`]) before the slot is chosen, as an identity update does
    /// before it is built: another device may have added a key, or an update that landed
    /// without its confirmation may already have added these. A slot planned from a stale
    /// cache would be an update that adds a key at an id already taken, which the network
    /// refuses after the fee is charged.
    ///
    /// The keys take the key ids after the identity's highest, the recipient key first, where
    /// the wallet can derive a key there, at its identity index ([`added_key_ids`]).
    /// They are added with one identity update and must be registered under those ids, since
    /// the wallet opens an exchange with the key at the slot of the id the exchange names.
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
    /// identity index (where a key is needed), the refresh's error when the identity cannot be
    /// read from the network, and the SDK's error when the network's version cannot be proved.
    pub async fn key_exchange_key_slot(
        &self,
        identity_id: &Identifier,
    ) -> Result<Option<KeyExchangeKeySlot>, PlatformWalletError> {
        let network_version = network_protocol_version_now(&self.core.sdk).await?;
        let has_key_exchanges = network_has_key_exchanges_at(network_version)?;
        let identity_index = {
            let info = self
                .core
                .ledger()
                .read()
                .await
                .map_err(PlatformWalletError::before_dispatch)?;
            info.identity_manager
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
        let now = now_ms();
        let lacks_recipient_key = key_exchange_recipient_keys(&identity, now).next().is_none();
        let lacks_signing_key = key_exchange_initiator_keys(&identity, now).is_empty();
        let lacking = usize::from(lacks_recipient_key) + usize::from(lacks_signing_key);
        if lacking == 0 {
            return Ok(None);
        }
        let identity_index = identity_index.ok_or_else(|| {
            PlatformWalletError::IdentityIndexNotSet(*identity_id).before_dispatch()
        })?;
        let mut key_ids = added_key_ids(&identity, lacking)
            .ok_or_else(|| {
                PlatformWalletError::KeyDerivation(format!(
                    "identity {identity_id} has no key ids left the wallet can derive its keys for \
                     key exchanges at"
                ))
                .before_dispatch()
            })?
            .into_iter();
        Ok(Some(KeyExchangeKeySlot {
            identity_id: *identity_id,
            identity_index,
            recipient_key_id: if lacks_recipient_key {
                key_ids.next()
            } else {
                None
            },
            signing_key_id: if lacks_signing_key {
                key_ids.next()
            } else {
                None
            },
            network_version,
            issuer: Arc::downgrade(self.core.generation()),
        }))
    }

    /// Refuses unless this SDK can build the identity update that adds the keys at `slot`: an
    /// SDK pinned below the protocol version that brought a key type is refused
    /// ([`PlatformWalletError::IdentityKeysNeedNewerSdkVersion`]). Reads no seed, so a host asks
    /// this before it unlocks the mnemonic: the pin is then what has to change, not the unlock.
    /// The rule is the one every new key is held to (`refuse_keys_the_sdk_cannot_build`),
    /// applied to keys of the types, roles and bounds the slot takes. Their bytes are left
    /// empty: the rule reads a key's type and bounds, not its data, so nothing is derived.
    pub fn refuse_if_sdk_cannot_add_key_exchange_keys(
        &self,
        slot: &KeyExchangeKeySlot,
    ) -> Result<(), PlatformWalletError> {
        refuse_keys_the_sdk_cannot_build(
            self.core.sdk.version().protocol_version,
            slot.network_version,
            &slot.roles(),
        )
    }

    /// The keys the identity lacks for key exchanges, derived at `slot`
    /// ([`Self::key_exchange_key_slot`]) from the wallet's BIP39 `seed`, in key id order, each
    /// with its private key, for the host to add to the identity with one identity update: the
    /// key an exchange is written to ([`key_exchange_key`]) and the key that signs exchanges
    /// ([`key_exchange_signing_key`]), whichever the slot names. The update carries the signing
    /// key's proof of possession, which its private key makes; the key an exchange is written
    /// to carries none.
    ///
    /// The slot must be one this wallet gave: the wallet must hold `slot.identity_id` at
    /// `slot.identity_index`, or the keys would be derived where the identity's wallet does not
    /// look for them ([`PlatformWalletError::IdentityNotFound`], or
    /// [`PlatformWalletError::KeyDerivation`] for another index). `seed` must be this wallet's,
    /// as for [`Self::new_identity_keys_now`]. An SDK pinned below the protocol version that
    /// brought a key type is refused before the seed is read
    /// ([`Self::refuse_if_sdk_cannot_add_key_exchange_keys`]). A wallet removed or re-created
    /// since the handle was taken is refused as
    /// [`PlatformWalletError::WalletRemovedBeforeKeysStored`]. Every error is marked as made
    /// before anything was dispatched.
    pub async fn key_exchange_keys_at(
        &self,
        seed: &[u8; 64],
        slot: &KeyExchangeKeySlot,
    ) -> Result<Vec<NewIdentityKey>, PlatformWalletError> {
        self.refuse_a_slot_of_another_wallet(&slot.issuer, &slot.identity_id, slot.identity_index)
            .await?;
        self.refuse_if_sdk_cannot_add_key_exchange_keys(slot)?;
        self.refuse_a_seed_of_another_wallet(seed)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let network = self.core.sdk.network;
        let mut keys = Vec::with_capacity(2);
        if let Some(key_id) = slot.recipient_key_id {
            keys.push(
                key_exchange_key(seed, network, slot.identity_index, key_id)
                    .map_err(PlatformWalletError::before_dispatch)?,
            );
        }
        if let Some(key_id) = slot.signing_key_id {
            keys.push(
                key_exchange_signing_key(seed, network, slot.identity_index, key_id)
                    .map_err(PlatformWalletError::before_dispatch)?,
            );
        }
        keys.sort_by_key(|key| key.key.id());
        self.refuse_if_wallet_replaced()
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        Ok(keys)
    }

    /// Whether the identity `identity_id` of this wallet has yet to add a key for key
    /// exchanges: [`Self::key_exchange_key_slot`] gives a slot. Without the key an exchange is
    /// written to, no identity can write one to it; without the signing key, it cannot write
    /// one. Opening the exchanges it wrote needs neither. Errors as
    /// [`Self::key_exchange_key_slot`] does.
    pub async fn identity_needs_key_exchange_keys(
        &self,
        identity_id: &Identifier,
    ) -> Result<bool, PlatformWalletError> {
        Ok(self.key_exchange_key_slot(identity_id).await?.is_some())
    }

    /// Where the identity `identity_id` of this wallet adds the classical DashPay keys it lacks
    /// ([`ClassicalDashPayKeySlot`]), `None` when it lacks none. Reads no seed.
    ///
    /// What it lacks is judged by the rules a contact request is sent by, on the identity as
    /// the network holds it now:
    /// - an ENCRYPTION key, when it holds no key it can encrypt the requests it sends with
    ///   (`select_own_encryption_key`): it can send neither a `contactRequest` nor a
    ///   `privateContactRequest`;
    /// - a DECRYPTION key, when it holds no key a request can be encrypted to
    ///   (`select_recipient_key_index`, which takes an ENCRYPTION key where there is no
    ///   DECRYPTION key): nobody can send it either.
    ///
    /// So an identity created from protocol version 16, whose six keys are post-quantum and for
    /// key exchanges, lacks both, as does one created by an invitation reclaim before; an
    /// identity that holds only a DECRYPTION key lacks the ENCRYPTION key; and one that holds an
    /// ENCRYPTION key lacks nothing, with or without a DECRYPTION key, since requests reach it
    /// at that key. A key bound to anything but DashPay as a whole or its contact requests
    /// is no key a request can use, so it counts as absent. The answer is the same at every protocol version: the keys are not tied to
    /// one, and Platform admits them by identity update at each
    /// ([`Self::refuse_if_classical_dashpay_keys_cannot_be_added`] asks it).
    ///
    /// The identity is read from the network and folded into the wallet's cache
    /// ([`Self::refresh_identity`]) before the slot is chosen, as
    /// [`Self::key_exchange_key_slot`] does and for the same reason. The keys take the key ids
    /// after the identity's highest, the ENCRYPTION key first ([`added_key_ids`]), the order a
    /// create registers the pair in. An identity that also lacks its keys for key exchanges is
    /// given the same ids by [`Self::key_exchange_key_slot`] until one of the two updates has
    /// landed: a host sends one update, then asks for the other slot.
    ///
    /// Errors, each marked as made before anything was dispatched, as
    /// [`Self::key_exchange_key_slot`] gives them: [`PlatformWalletError::WalletNotFound`],
    /// [`PlatformWalletError::IdentityNotFound`], [`PlatformWalletError::IdentityIndexNotSet`]
    /// (where a key is needed), the refresh's error and the SDK's error when the network's
    /// version cannot be proved.
    pub async fn classical_dashpay_key_slot(
        &self,
        identity_id: &Identifier,
    ) -> Result<Option<ClassicalDashPayKeySlot>, PlatformWalletError> {
        let network_version = network_protocol_version_now(&self.core.sdk).await?;
        let identity_index = {
            let info = self
                .core
                .ledger()
                .read()
                .await
                .map_err(PlatformWalletError::before_dispatch)?;
            info.identity_manager
                .managed_identity(identity_id)
                .ok_or_else(|| {
                    PlatformWalletError::IdentityNotFound(*identity_id).before_dispatch()
                })?
                .identity_index
        };
        let identity = self
            .refresh_identity(identity_id)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let lacks_encryption_key = select_own_encryption_key(&identity).is_err();
        let lacks_decryption_key = select_recipient_key_index(&identity).is_err();
        let lacking = usize::from(lacks_encryption_key) + usize::from(lacks_decryption_key);
        if lacking == 0 {
            return Ok(None);
        }
        let identity_index = identity_index.ok_or_else(|| {
            PlatformWalletError::IdentityIndexNotSet(*identity_id).before_dispatch()
        })?;
        let mut key_ids = added_key_ids(&identity, lacking)
            .ok_or_else(|| {
                PlatformWalletError::KeyDerivation(format!(
                    "identity {identity_id} has no key ids left the wallet can derive its \
                     classical DashPay keys at"
                ))
                .before_dispatch()
            })?
            .into_iter();
        Ok(Some(ClassicalDashPayKeySlot {
            identity_id: *identity_id,
            identity_index,
            encryption_key_id: if lacks_encryption_key {
                key_ids.next()
            } else {
                None
            },
            decryption_key_id: if lacks_decryption_key {
                key_ids.next()
            } else {
                None
            },
            network_version,
            issuer: Arc::downgrade(self.core.generation()),
        }))
    }

    /// Refuses unless the keys at `slot` can be added with an identity update: this SDK can
    /// build it ([`PlatformWalletError::IdentityKeysNeedNewerSdkVersion`], the rule every new
    /// key is held to) and Platform, at the protocol version the slot was taken at, admits the
    /// keys ([`PlatformWalletError::IdentityKeysUpdateRefused`]: dpp's own check of the keys an
    /// update adds, which is where a later version that ends the classical pair would refuse
    /// it). Reads no seed, so a host asks this before it unlocks the mnemonic. The keys are
    /// checked by their types, roles and bounds, with a placeholder for their bytes. Every
    /// error is marked as made before anything was dispatched.
    pub fn refuse_if_classical_dashpay_keys_cannot_be_added(
        &self,
        slot: &ClassicalDashPayKeySlot,
    ) -> Result<(), PlatformWalletError> {
        let platform_version = PlatformVersion::get(slot.network_version).map_err(|_| {
            PlatformWalletError::NetworkProtocolVersionUnsupported {
                network: slot.network_version,
                latest_supported: PlatformVersion::latest().protocol_version,
            }
            .before_dispatch()
        })?;
        // The key ids stand in for the keys' bytes, so that the check, which also refuses two
        // keys with the same bytes, reads the roles alone
        let roles: Vec<IdentityPublicKey> = slot
            .purposes()
            .map(|(purpose, key_id)| {
                classical_dashpay_public_key(key_id, purpose, key_id.to_be_bytes().to_vec())
            })
            .collect();
        refuse_keys_the_sdk_cannot_build(
            self.core.sdk.version().protocol_version,
            slot.network_version,
            &roles,
        )?;
        refuse_added_keys_the_network_refuses(&roles, None, platform_version)
            .map_err(PlatformWalletError::before_dispatch)
    }

    /// The classical DashPay keys the identity lacks, derived at `slot`
    /// ([`Self::classical_dashpay_key_slot`]) from the wallet's BIP39 `seed`, in key id order,
    /// each with its private key, for the host to add to the identity with one identity update:
    /// the ENCRYPTION and the DECRYPTION key of the pair ([`classical_dashpay_key`]), whichever
    /// the slot names. The update carries each key's proof of possession, which its private key
    /// makes.
    ///
    /// The slot must be one this wallet gave, for an identity it holds at the slot's index, and
    /// `seed` must be this wallet's, as for [`Self::key_exchange_keys_at`]. Keys that cannot be
    /// added are refused before the seed is read
    /// ([`Self::refuse_if_classical_dashpay_keys_cannot_be_added`]). A wallet removed or
    /// re-created since the handle was taken is refused as
    /// [`PlatformWalletError::WalletRemovedBeforeKeysStored`]. Every error is marked as made
    /// before anything was dispatched.
    pub async fn classical_dashpay_keys_at(
        &self,
        seed: &[u8; 64],
        slot: &ClassicalDashPayKeySlot,
    ) -> Result<Vec<NewIdentityKey>, PlatformWalletError> {
        self.refuse_a_slot_of_another_wallet(&slot.issuer, &slot.identity_id, slot.identity_index)
            .await?;
        self.refuse_if_classical_dashpay_keys_cannot_be_added(slot)?;
        self.refuse_a_seed_of_another_wallet(seed)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let network = self.core.sdk.network;
        let master =
            master_key_from_seed(network, seed).map_err(PlatformWalletError::before_dispatch)?;
        let keys = slot
            .purposes()
            .map(|(purpose, key_id)| {
                classical_dashpay_key(&master, network, slot.identity_index, key_id, purpose)
                    .map_err(PlatformWalletError::before_dispatch)
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.refuse_if_wallet_replaced()
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        Ok(keys)
    }

    /// Whether the identity `identity_id` of this wallet has yet to add a classical DashPay
    /// key: [`Self::classical_dashpay_key_slot`] gives a slot. Without the ENCRYPTION key it
    /// cannot send a `contactRequest` or a `privateContactRequest`; with neither key, nobody
    /// can send it one. Contact requests through a key exchange need neither. Errors as
    /// [`Self::classical_dashpay_key_slot`] does.
    pub async fn identity_needs_classical_dashpay_keys(
        &self,
        identity_id: &Identifier,
    ) -> Result<bool, PlatformWalletError> {
        Ok(self
            .classical_dashpay_key_slot(identity_id)
            .await?
            .is_some())
    }

    /// Refuses a slot for keys an identity adds unless this wallet gave it and still holds
    /// `identity_id` at `identity_index`: keys derived for another wallet's slot would lie
    /// where the identity's wallet does not look for them. Marked as made before anything was
    /// dispatched.
    async fn refuse_a_slot_of_another_wallet(
        &self,
        issuer: &Weak<WalletGeneration>,
        identity_id: &Identifier,
        identity_index: u32,
    ) -> Result<(), PlatformWalletError> {
        if !Weak::ptr_eq(issuer, &Arc::downgrade(self.core.generation())) {
            return Err(PlatformWalletError::KeyDerivation(format!(
                "the slot for identity {identity_id} was given by another wallet: only the \
                 wallet that gave it derives the keys there"
            ))
            .before_dispatch());
        }
        let info = self
            .core
            .ledger()
            .read()
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let held_index = info
            .identity_manager
            .managed_identity(identity_id)
            .ok_or_else(|| PlatformWalletError::IdentityNotFound(*identity_id).before_dispatch())?
            .identity_index;
        if held_index != Some(identity_index) {
            return Err(PlatformWalletError::KeyDerivation(format!(
                "the slot is for identity {identity_id} at identity index {identity_index}, \
                 which this wallet holds at {held_index:?}: it was taken from another wallet"
            ))
            .before_dispatch());
        }
        Ok(())
    }

    /// How `identity_id`, an identity of this wallet, sends a contact request to `contact_id`
    /// now, or replies to one from it ([`ContactRequestRoute`]). Hosts choose what to offer from
    /// it, and hold no protocol version of their own.
    ///
    /// DashPay's older types come first wherever they work, because only they give the contact a
    /// key Core can pay. They work when the network's DashPay contract takes new ones (read and
    /// proved on every call), the identity holds a key to encrypt one with and the contact a key
    /// to encrypt one to. Otherwise the request goes through a key exchange, where the network
    /// has those; whether the contact holds a key an exchange is written to is left to the send,
    /// which refuses with [`PlatformWalletError::KeyExchangeRecipientKeyMissing`].
    ///
    /// Two identities the wallet tracks a request through a key exchange between stay with that.
    /// After one it sent, the contact would pass over an older one (`freshness`). One it received
    /// is answered the way it came, not over secp256k1 alone.
    ///
    /// Without a `contact_id` the contact's side is not judged: ask again once it is known.
    pub async fn contact_request_route(
        &self,
        identity_id: &Identifier,
        contact_id: Option<&Identifier>,
    ) -> WalletResult<ContactRequestRoute> {
        let network_version = network_protocol_version_now(&self.core.sdk).await?;
        if !network_has_key_exchanges_at(network_version)? {
            return Ok(ContactRequestRoute::Classical);
        }
        if !self
            .has_request_through_key_exchange(identity_id, contact_id)
            .await?
            && self
                .older_request_works(identity_id, contact_id)
                .await
                .map_err(PlatformWalletError::before_dispatch)?
        {
            return Ok(ContactRequestRoute::Classical);
        }
        if self.identity_needs_key_exchange_keys(identity_id).await? {
            Ok(ContactRequestRoute::KeyExchangeKeysMissing)
        } else {
            Ok(ContactRequestRoute::KeyExchange)
        }
    }

    /// [`Self::contact_request_route`] to the identity whose auto-accept QR `uri` was scanned.
    pub async fn contact_request_route_from_qr(
        &self,
        identity_id: &Identifier,
        uri: &str,
    ) -> WalletResult<ContactRequestRoute> {
        let (contact_id, _) = self
            .dashpay()
            .contact_request_of_qr(uri)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        self.contact_request_route(identity_id, Some(&contact_id))
            .await
    }

    async fn has_request_through_key_exchange(
        &self,
        identity_id: &Identifier,
        contact_id: Option<&Identifier>,
    ) -> WalletResult<bool> {
        let info = self
            .core
            .ledger()
            .read()
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let dashpay = info
            .identity_manager
            .managed_identity(identity_id)
            .ok_or_else(|| PlatformWalletError::IdentityNotFound(*identity_id).before_dispatch())?
            .dashpay();
        Ok(contact_id.is_some_and(|contact_id| {
            [
                dashpay.outgoing_request(contact_id),
                dashpay.incoming_request(contact_id),
            ]
            .into_iter()
            .flatten()
            .any(ContactRequest::came_through_key_exchange)
        }))
    }

    async fn older_request_works(
        &self,
        identity_id: &Identifier,
        contact_id: Option<&Identifier>,
    ) -> WalletResult<bool> {
        match self
            .dashpay()
            .refuse_dashpay_type_closed_to_new_documents(CONTACT_REQUEST_DOCUMENT_TYPE_NAME)
            .await
        {
            Ok(()) => {}
            Err(PlatformWalletError::DocumentTypeClosedToNewDocuments { .. }) => return Ok(false),
            Err(error) => return Err(error),
        }
        if select_own_encryption_key(&self.refresh_identity(identity_id).await?).is_err() {
            return Ok(false);
        }
        let Some(contact_id) = contact_id else {
            return Ok(true);
        };
        // As a private request looks its recipient up: the route may turn out to be one
        let (contact, _) = Identity::fetch_with_metadata(
            &self.core.sdk,
            *contact_id,
            Some(PRIVATE_RECIPIENT_LOOKUP),
        )
        .await
        .map_err(PlatformWalletError::identity_failure(
            "Failed to fetch the contact's identity",
        ))?;
        let contact = contact.ok_or(PlatformWalletError::IdentityNotFound(*contact_id))?;
        Ok(select_recipient_key_index(&contact).is_ok())
    }

    /// [`new_identity_takes_classical_dashpay_keys`] at the protocol version the network runs as
    /// of this call (one proved query, as the funding minimum proves it): whether a new identity
    /// of this wallet may register the classical DashPay pair, for a screen to decide before
    /// any key is derived. Needs no seed. Refused, as made before anything was dispatched, when
    /// the network's version cannot be proved or is one this build has no tables for.
    pub async fn new_identity_takes_classical_dashpay_keys_now(
        &self,
    ) -> Result<bool, PlatformWalletError> {
        new_identity_takes_classical_dashpay_keys(
            network_protocol_version_now(&self.core.sdk).await?,
        )
    }

    /// [`new_identity_funding_minimum_now`] on this wallet's SDK and network: the credits an
    /// asset lock funding a new identity of this wallet must hold, with the classical DashPay
    /// pair the host registers when `include_dashpay_keys` and the network has no key exchange
    /// contract yet (a new identity registers no pair where it has), for a screen to show before
    /// any key is derived. Needs no seed.
    pub async fn new_identity_funding_minimum_now(
        &self,
        include_dashpay_keys: bool,
    ) -> WalletResult<Credits> {
        new_identity_funding_minimum_now(
            &self.core.sdk,
            self.core.sdk.network,
            include_dashpay_keys,
        )
        .await
    }

    /// Hands each of `keys`, in order, to `persist`, the host's store for a key's private key,
    /// while this handle's wallet is still the one the wallet manager holds, and returns each
    /// key without its private key, which is wiped as soon as `persist` returns.
    ///
    /// Before each key the wallet is checked ([`Self::refuse_if_wallet_replaced`]): once it was
    /// removed, or re-created under its id, since this handle was taken, no further key is handed
    /// over and [`PlatformWalletError::WalletRemovedBeforeKeysStored`] is returned. The wallet's
    /// lifecycle gate is held, shared, for the whole loop, so a removal that starts while it runs
    /// waits for it to end; `persist` must therefore return in bounded time (a Keychain or Keystore
    /// write). A failure `persist` returns ends the loop with it. Keys handed over before a refusal
    /// or a failure stay where `persist` put them; the rest are wiped.
    ///
    /// `persist` runs on the thread that polls this future, so a host whose store must be
    /// called on its own thread blocks on this future there.
    pub async fn persist_new_identity_keys(
        &self,
        keys: Vec<NewIdentityKey>,
        mut persist: impl FnMut(&NewIdentityKey) -> Result<(), PlatformWalletError>,
    ) -> WalletResult<Vec<PersistedNewIdentityKey>> {
        let _gate = self.core.generation().payment_guard().await;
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

    /// Hands `keys`, with their private keys, to `hand_over` (the host's copy of them, returned
    /// to it rather than stored key by key as [`Self::persist_new_identity_keys`] does) while
    /// this handle's wallet is still the one the wallet manager holds: under the generation's
    /// payment guard, so a teardown waits for the handoff, and after
    /// [`Self::refuse_if_wallet_replaced`]. Refused, the keys are wiped and `hand_over` never
    /// runs. `hand_over` runs on the thread that polls this future and must return in bounded
    /// time.
    pub async fn hand_over_new_identity_keys<R>(
        &self,
        keys: Vec<NewIdentityKey>,
        hand_over: impl FnOnce(Vec<NewIdentityKey>) -> R,
    ) -> Result<R, PlatformWalletError> {
        let _gate = self.core.generation().payment_guard().await;
        self.refuse_if_wallet_replaced().await?;
        Ok(hand_over(keys))
    }

    /// Refuses, as [`PlatformWalletError::WalletRemovedBeforeKeysStored`], once this handle's
    /// wallet is no longer the one the wallet manager holds: it was removed, or re-created under
    /// its id, since the handle was taken. For a caller about to hand a new identity's keys to
    /// the host's store, which must not receive the keys of a wallet that is gone.
    pub async fn refuse_if_wallet_replaced(&self) -> WalletResult<()> {
        self.core.ledger().read().await.map(|_| ()).map_err(|_| {
            PlatformWalletError::WalletRemovedBeforeKeysStored(hex::encode(self.core.wallet_id))
        })
    }
}

/// Produces the wallet's BIP39 seed on demand, for a registration to check the keys of the
/// identity Platform accepted against the keys the wallet derives at their slots: a key of a type
/// not stamped with a derivation breadcrumb by type alone (`ML_DSA_65` among them) takes one only
/// when it is the key the wallet derives there. For a new lock it is called once Platform
/// accepted, and only when such a key was registered, so such a registration that needs none
/// never reads the seed; a seed that is not this wallet's is then not used, as if none was given.
/// A registration resumed from a tracked lock calls it once, before anything is relayed or
/// signed, to check that every key is the one the wallet derives at the lock's slot, and is
/// refused without it or with another wallet's seed. An identity update asks for it as a new lock's
/// registration does, for the keys it added. The seed is wiped when the caller drops it.
pub type IdentityKeySeedResolver<'a> =
    &'a (dyn Fn() -> WalletResult<Zeroizing<[u8; 64]>> + Send + Sync);

fn takes_a_breadcrumb_once_checked(key_type: KeyType) -> bool {
    identity_key_derivation(key_type).is_some() && !takes_a_derivation_breadcrumb(key_type)
}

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
                        "the identity's key is not the key the wallet derives at its slot; \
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
                        "could not check the identity's key against the wallet's seed; it \
                         is stored without a derivation breadcrumb"
                    );
                    None
                }
            }
        })
        .collect()
}

impl IdentityWallet {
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
                    "could not read the wallet's seed to check the identity's keys; the keys \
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
                "the seed given to check the identity's keys is not shown to be this \
                 wallet's; the keys that need the check are stored without a derivation \
                 breadcrumb"
            );
            return BTreeSet::new();
        }
        seed_verified_key_ids(&seed, self.core.sdk.network, identity_index, keys, flow)
    }

    /// Refuses an identity registration resumed from the tracked lock at `out_point` unless
    /// every one of `keys` is the key this wallet derives at slot `identity_index` for its key id
    /// and type ([`derive_identity_key_from_seed_for_key`]): one that is not (derived at another
    /// slot or key id, of a type the wallet does not derive, or that cannot be checked) is
    /// [`PlatformWalletError::IdentityKeysNotDerivedAtSlot`], naming every such key. The seed is
    /// read once, through `key_seed`, and must be this wallet's
    /// ([`Self::refuse_a_seed_of_another_wallet`]); a resume given no way to read it is refused
    /// ([`PlatformWalletError::InvalidParameter`]), since its keys cannot be checked.
    ///
    /// Returns the ids of the keys that take a derivation breadcrumb only once checked against
    /// the seed (the ones [`Self::seed_verified_key_ids_from`] would return after Platform
    /// accepted), so the accepted registration need not read the seed again.
    pub(crate) async fn refuse_keys_not_derived_at_slot<'a>(
        &self,
        key_seed: Option<IdentityKeySeedResolver<'_>>,
        out_point: OutPoint,
        identity_index: u32,
        keys: impl IntoIterator<Item = &'a IdentityPublicKey> + Clone,
    ) -> WalletResult<BTreeSet<KeyID>> {
        let resolve_seed = key_seed.ok_or_else(|| {
            PlatformWalletError::InvalidParameter(
                "a registration resumed from a tracked asset lock needs the wallet's seed, to \
                 check that its keys are derived at the lock's identity slot"
                    .to_string(),
            )
        })?;
        let seed = resolve_seed()?;
        self.refuse_a_seed_of_another_wallet(&seed).await?;
        let not_derived =
            keys_not_derived_at_slot(&seed, self.core.sdk.network, identity_index, keys.clone());
        if !not_derived.is_empty() {
            return Err(PlatformWalletError::IdentityKeysNotDerivedAtSlot {
                out_point,
                identity_index,
                key_ids: not_derived,
            });
        }
        Ok(keys
            .into_iter()
            .filter(|key| takes_a_breadcrumb_once_checked(key.key_type()))
            .map(|key| key.id())
            .collect())
    }
}

/// The ids of `keys` that are not the key the wallet whose BIP39 seed is `seed` derives at slot
/// `identity_index` for their key id and type, in the order given: a key of a type the wallet
/// does not derive ([`identity_key_derivation`]), one derived elsewhere, and one that cannot be
/// checked against the derived key are all among them.
pub(crate) fn keys_not_derived_at_slot<'a>(
    seed: &[u8; 64],
    network: Network,
    identity_index: u32,
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
) -> Vec<KeyID> {
    keys.into_iter()
        .filter(|key| {
            identity_key_derivation(key.key_type()).is_none()
                || !matches!(
                    derive_identity_key_from_seed_for_key(
                        seed,
                        network,
                        key.key_type(),
                        identity_index,
                        key.id(),
                        key.data().as_slice(),
                    ),
                    Ok(Some(_))
                )
        })
        .map(|key| key.id())
        .collect()
}

#[cfg(test)]
mod tests;
