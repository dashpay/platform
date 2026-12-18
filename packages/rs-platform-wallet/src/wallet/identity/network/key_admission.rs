//! The checks the keys of an identity the wallet is about to register pass before the
//! registration costs anything, in one place: the SDK's identity create key check
//! (`dash_sdk::platform::identity_keys`), then the wallet's creation key policy
//! ([`CreationKeyPolicy`]).
//!
//! One rule here is the wallet's own, not Platform's: where the network has the key exchange
//! contract, a new identity does not register the classical DashPay pair
//! ([`refuse_classical_dashpay_keys`]). Platform still admits the pair; DashPay contacts move to
//! key exchanges there.

use std::collections::BTreeMap;
use std::future::Future;

use dash_sdk::platform::identity_keys::{
    check_identity_create_keys, has_key_exchange_contract, identity_create_keys_time_ms,
    IdentityCreateKeysCheck, IdentityCreateKeysError,
};
use dash_sdk::Sdk;
use dpp::data_contracts::SystemDataContract;
use dpp::identity::contract_bounds::ContractBounds;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{IdentityPublicKey, KeyID, KeyType, Purpose};
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::version::PlatformVersion;

use super::creation_key_policy::{refuse_keys_outside_policy, IdentityCreationKeysError};
use super::CreationKeyPolicy;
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

/// The keys of a new identity an invitation claim registers, checked before the voucher is
/// read at the one protocol version `network_version` proves
/// (`Sdk::network_protocol_version_now`): [`refuse_classical_dashpay_keys`] first, then
/// [`refuse_new_identity_keys_at`]. Refused, as made before anything was dispatched, when the
/// version cannot be proved. Returns that version.
pub(crate) async fn refuse_claimed_identity_keys(
    sdk: &Sdk,
    keys: &BTreeMap<KeyID, IdentityPublicKey>,
    policy: &CreationKeyPolicy,
    network_version: impl Future<Output = Result<u32, dash_sdk::Error>>,
) -> Result<u32, PlatformWalletError> {
    let network_version = proved_network_version(network_version).await?;
    refuse_classical_dashpay_keys(network_version, keys.values())?;
    refuse_new_identity_keys_at(sdk, keys, policy, network_version)?;
    Ok(network_version)
}

async fn proved_network_version(
    network_version: impl Future<Output = Result<u32, dash_sdk::Error>>,
) -> Result<u32, PlatformWalletError> {
    network_version.await.map_err(|error| {
        identity_create_keys_refusal(IdentityCreateKeysError::NetworkVersion(Box::new(error)))
    })
}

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
        IdentityCreateKeysError::NotActiveForSdk {
            active_from,
            sdk,
            network,
        } => PlatformWalletError::IdentityKeysNeedNewerSdkVersion {
            sdk_version: sdk,
            network_version: network,
            active_from,
        },
        IdentityCreateKeysError::KeyIdMismatch { map_key, key_id } => {
            IdentityCreationKeysError::KeyIdMismatch { map_key, key_id }.into()
        }
        IdentityCreateKeysError::MasterKeyNotAtZero => {
            IdentityCreationKeysError::MasterKeyNotAtZero.into()
        }
        IdentityCreateKeysError::DisabledKey { key_id } => {
            IdentityCreationKeysError::DisabledKey { key_id }.into()
        }
        IdentityCreateKeysError::AlreadyExpired { key_id, .. } => {
            IdentityCreationKeysError::ExpiredKey { key_id }.into()
        }
        other @ (IdentityCreateKeysError::NotActive { .. }
        | IdentityCreateKeysError::Refused { .. }
        | IdentityCreateKeysError::Check(_)) => {
            PlatformWalletError::InvalidIdentityData(other.to_string())
        }
    }
    .before_dispatch()
}

/// Refuses keys the wallet derived that an identity create at `network_version`, built at
/// `sdk_version`, cannot register, by the SDK's check (`check_identity_create_keys`): a key of
/// a type that does not exist there yet, a key set Platform's key structure check of that
/// version refuses, or a version this build has no tables for. Derived keys carry no expiry, so
/// no time is read. Every refusal is marked as made before anything was dispatched.
pub(crate) fn refuse_keys_the_network_refuses(
    keys: &BTreeMap<KeyID, IdentityPublicKey>,
    network_version: u32,
    sdk_version: u32,
) -> Result<(), PlatformWalletError> {
    check_identity_create_keys(
        keys,
        IdentityCreateKeysCheck {
            network_version,
            sdk_version,
            now_ms: 0,
            require_master_at_zero: true,
        },
    )
    .map_err(identity_create_keys_refusal)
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

/// Refuses the keys of a new identity before a registration funds or submits anything:
/// [`refuse_new_identity_keys_at`] at the protocol version the network proves as of this call
/// (`Sdk::network_protocol_version_now`, one proved query). For a new identity's keys only:
/// every create the wallet funds or submits checks them here. Returns the network's version the
/// keys were checked at: the one this call proved, never one a concurrent answer proved since.
pub(crate) async fn refuse_new_identity_keys(
    sdk: &Sdk,
    keys: &BTreeMap<KeyID, IdentityPublicKey>,
    policy: &CreationKeyPolicy,
) -> Result<u32, PlatformWalletError> {
    let network_version = proved_network_version(sdk.network_protocol_version_now()).await?;
    refuse_new_identity_keys_at(sdk, keys, policy, network_version)?;
    Ok(network_version)
}

/// The SDK's check of the keys of a new identity at `network_version`
/// (`check_identity_create_keys`), with the MASTER key asked for at id 0, by which the wallet
/// finds the identity again; then the wallet's own rule at that version
/// ([`refuse_classical_dashpay_keys`]); then [`refuse_keys_the_sdk_cannot_build`] at the SDK's
/// version; then `policy`. Expiry is judged against the time of the latest block a verified
/// answer showed, and against the device clock only when no block time is known.
fn refuse_new_identity_keys_at(
    sdk: &Sdk,
    keys: &BTreeMap<KeyID, IdentityPublicKey>,
    policy: &CreationKeyPolicy,
    network_version: u32,
) -> Result<(), PlatformWalletError> {
    let now_ms = identity_create_keys_time_ms(sdk);
    let check = IdentityCreateKeysCheck {
        network_version,
        sdk_version: network_version,
        now_ms,
        require_master_at_zero: true,
    };
    check_identity_create_keys(keys, check).map_err(identity_create_keys_refusal)?;
    refuse_classical_dashpay_keys(network_version, keys.values())?;
    refuse_keys_the_sdk_cannot_build(
        sdk.version().protocol_version,
        network_version,
        keys.values(),
    )?;
    refuse_keys_outside_policy(keys, policy, now_ms)
}

#[cfg(test)]
mod tests;
