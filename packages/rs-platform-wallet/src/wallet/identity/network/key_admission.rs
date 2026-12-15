//! Platform's admission rules for the keys of an identity the wallet is about to register,
//! checked before the registration costs anything.
//!
//! A registration whose keys Platform refuses costs the payer: an asset-lock-funded one locks
//! Core funds (and a key structure refusal is charged to the lock), an address-funded one is
//! charged to its input addresses. From protocol version 16 Platform refuses the classical keys
//! a new identity can no longer register, and before it the key types that start at 16. So the
//! wallet checks the keys at the protocol version the network proves now, before it funds or
//! submits a registration.
//!
//! The SDK builds the identity create at its own protocol version, which a pin can hold below
//! the network's. A key set the network admits that the SDK's version cannot carry is refused
//! too, before anything is funded: the SDK would refuse to build it only once the funds are
//! committed.
//!
//! One rule here is the wallet's own, not Platform's: where the network has the key exchange
//! contract, a new identity does not register the classical DashPay pair
//! ([`refuse_classical_dashpay_keys`]). Platform still admits the pair; DashPay contacts move to
//! key exchanges there.

use dash_sdk::platform::identity_keys::{
    check_identity_create_keys, has_key_exchange_contract, IdentityCreateKeysError,
};
use dash_sdk::Sdk;
use dpp::data_contracts::SystemDataContract;
use dpp::identity::contract_bounds::ContractBounds;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{IdentityPublicKey, KeyID, KeyType, Purpose};
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::version::PlatformVersion;

use crate::error::PlatformWalletError;

/// The DashPay document type the classical DashPay pair is bound to, the one the DashPay
/// contract requires an identity encryption and decryption key bound to
/// (`requiresIdentityEncryptionBoundedKey`, `requiresIdentityDecryptionBoundedKey`).
pub(crate) const DASHPAY_KEYS_DOCUMENT_TYPE: &str = "contactRequest";

/// Whether a network at protocol version `network_version` has the key exchange contract, read
/// from that version's system contracts. Where it does, an identity that wants to be written
/// key exchanges adds the key they are written to, and a new identity does not register the
/// classical DashPay pair ([`refuse_classical_dashpay_keys`]). A version this build has no
/// tables for is refused, marked as made before anything was dispatched.
pub(crate) fn network_has_key_exchanges_at(
    network_version: u32,
) -> Result<bool, PlatformWalletError> {
    let platform_version = PlatformVersion::get(network_version).map_err(|_| {
        PlatformWalletError::NetworkProtocolVersionUnsupported {
            network: network_version,
            latest_supported: PlatformVersion::latest().protocol_version,
        }
        .before_dispatch()
    })?;
    Ok(has_key_exchange_contract(platform_version))
}

/// Whether `key` is one of the classical DashPay pair: an `ECDSA_SECP256K1` ENCRYPTION or
/// DECRYPTION key bound to DashPay's `contactRequest` documents
/// ([`DASHPAY_KEYS_DOCUMENT_TYPE`]). An unbound key of that type and purpose, or one bound
/// elsewhere, is not.
pub(crate) fn is_classical_dashpay_key(key: &IdentityPublicKey) -> bool {
    key.key_type() == KeyType::ECDSA_SECP256K1
        && matches!(key.purpose(), Purpose::ENCRYPTION | Purpose::DECRYPTION)
        && matches!(
            key.contract_bounds(),
            Some(ContractBounds::SingleContractDocumentType { id, document_type_name })
                if *id == SystemDataContract::Dashpay.id()
                    && document_type_name == DASHPAY_KEYS_DOCUMENT_TYPE
        )
}

/// Refuses the classical DashPay pair ([`is_classical_dashpay_key`]) among the keys of a new
/// identity where the network at `network_version` has the key exchange contract
/// ([`network_has_key_exchanges_at`]): as
/// [`PlatformWalletError::NewIdentityClassicalDashPayKeys`], naming those keys, marked as made
/// before anything was dispatched. The wallet's rule, not Platform's, which still admits the
/// pair: there a new identity's DashPay contacts are key exchanges, and its keys stay out of a
/// pair no new contact is made with. Below that version the pair passes, as it is how DashPay
/// works there.
///
/// For a new identity only: an identity update is not checked, and an identity that already
/// holds the pair keeps it.
pub(crate) fn refuse_classical_dashpay_keys<'a>(
    network_version: u32,
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
) -> Result<(), PlatformWalletError> {
    let key_ids: Vec<KeyID> = keys
        .into_iter()
        .filter(|key| is_classical_dashpay_key(key))
        .map(|key| key.id())
        .collect();
    if key_ids.is_empty() || !network_has_key_exchanges_at(network_version)? {
        return Ok(());
    }
    Err(PlatformWalletError::NewIdentityClassicalDashPayKeys {
        key_ids,
        network_version,
    }
    .before_dispatch())
}

/// [`refuse_classical_dashpay_keys`] at the protocol version the network runs as of this call
/// (`Sdk::network_protocol_version_now`, one proved query), for a create whose other checks
/// are made elsewhere (an invitation claim, which the SDK checks against Platform's rules).
/// Keys without the pair are let through with no query. Refused, as made before anything was
/// dispatched, when the pair is among them and the version cannot be proved: whether the
/// network has key exchanges is then not known.
pub(crate) async fn refuse_classical_dashpay_keys_now<'a>(
    sdk: &Sdk,
    keys: impl IntoIterator<Item = &'a IdentityPublicKey> + Clone,
) -> Result<(), PlatformWalletError> {
    if !keys.clone().into_iter().any(is_classical_dashpay_key) {
        return Ok(());
    }
    let network_version = sdk.network_protocol_version_now().await.map_err(|error| {
        identity_create_keys_refusal(IdentityCreateKeysError::NetworkVersion(Box::new(error)))
    })?;
    refuse_classical_dashpay_keys(network_version, keys)
}

/// Refuses keys that an identity create at `network_version` cannot register, by the SDK's rule
/// (`dash_sdk::platform::identity_keys::check_identity_create_keys`): a key of a type that does
/// not exist there yet, or a key set Platform's key structure check of that version refuses. A
/// version this build has no tables for is refused, as the keys cannot be checked. Every refusal
/// is marked as made before anything was dispatched.
pub(crate) fn refuse_keys_the_network_refuses<'a>(
    network_version: u32,
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
) -> Result<(), PlatformWalletError> {
    check_identity_create_keys(network_version, keys).map_err(identity_create_keys_refusal)
}

/// The wallet's error for the SDK's refusal of an identity create's keys, marked as made before
/// anything was dispatched: a network version this build has no tables for is
/// [`PlatformWalletError::NetworkProtocolVersionUnsupported`], a network version that could not
/// be proved is the SDK's error ([`PlatformWalletError::Sdk`]), any other refusal
/// [`PlatformWalletError::InvalidIdentityData`] with the SDK's reason.
pub(crate) fn identity_create_keys_refusal(error: IdentityCreateKeysError) -> PlatformWalletError {
    match error {
        IdentityCreateKeysError::UnknownProtocolVersion {
            network,
            latest_supported,
        } => PlatformWalletError::NetworkProtocolVersionUnsupported {
            network,
            latest_supported,
        },
        IdentityCreateKeysError::NetworkVersion(error) => PlatformWalletError::Sdk(*error),
        other => PlatformWalletError::InvalidIdentityData(other.to_string()),
    }
    .before_dispatch()
}

/// Refuses `keys`, which the network admits at `network_version`, when an identity create
/// carrying them is not active at `sdk_version`, the protocol version the SDK builds the
/// transition at (dpp's `IdentityPublicKeyInCreation::identity_create_active_version_range`, the
/// rule the SDK's own check applies): an SDK pinned below the version that brought a key type
/// would refuse to build the create, or build one the network cannot take. Refused as
/// [`PlatformWalletError::IdentityKeysNeedNewerSdkVersion`], marked as made before anything was
/// dispatched. The keys are never swapped for a set the SDK can build: the network may refuse
/// that one.
pub(crate) fn refuse_keys_the_sdk_cannot_build<'a>(
    sdk_version: u32,
    network_version: u32,
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
) -> Result<(), PlatformWalletError> {
    let keys: Vec<IdentityPublicKeyInCreation> = keys
        .into_iter()
        .map(IdentityPublicKeyInCreation::from)
        .collect();
    let active = IdentityPublicKeyInCreation::identity_create_active_version_range(&keys);
    if active.contains(&sdk_version) {
        return Ok(());
    }
    Err(PlatformWalletError::IdentityKeysNeedNewerSdkVersion {
        sdk_version,
        network_version,
        active_from: *active.start(),
    }
    .before_dispatch())
}

/// [`refuse_keys_the_network_refuses`] at the protocol version the network runs as of this call
/// (`Sdk::network_protocol_version_now`, one proved query, as the keys of a new identity are
/// decided), then the wallet's own rule for a new identity's keys at that version
/// ([`refuse_classical_dashpay_keys`]), then [`refuse_keys_the_sdk_cannot_build`] at the SDK's
/// version. For a new identity's keys only: every create the wallet funds or submits checks
/// them here. Returns the network's version the keys were checked at: the one this call
/// proved, never one a concurrent answer proved since.
///
/// Refused when that version cannot be proved: the version the network applies is then not
/// known, and the keys cannot be checked. Every refusal is marked as made before anything was
/// dispatched, so a caller that has not funded anything can run again, and a caller holding a
/// lock keeps it for a resume.
pub(crate) async fn refuse_keys_the_network_refuses_now<'a>(
    sdk: &Sdk,
    keys: impl IntoIterator<Item = &'a IdentityPublicKey> + Clone,
) -> Result<u32, PlatformWalletError> {
    let network_version = sdk.network_protocol_version_now().await.map_err(|error| {
        identity_create_keys_refusal(IdentityCreateKeysError::NetworkVersion(Box::new(error)))
    })?;
    refuse_keys_the_network_refuses(network_version, keys.clone())?;
    refuse_classical_dashpay_keys(network_version, keys.clone())?;
    refuse_keys_the_sdk_cannot_build(sdk.version().protocol_version, network_version, keys)?;
    Ok(network_version)
}

#[cfg(test)]
mod tests;
