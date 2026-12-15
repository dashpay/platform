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

use dash_sdk::platform::identity_keys::{check_identity_create_keys, IdentityCreateKeysError};
use dash_sdk::Sdk;
use dpp::identity::IdentityPublicKey;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;

use crate::error::PlatformWalletError;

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
/// decided), then [`refuse_keys_the_sdk_cannot_build`] at the SDK's version. Returns the
/// network's version the keys were checked at: the one this call proved, never one a concurrent
/// answer proved since.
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
    refuse_keys_the_sdk_cannot_build(sdk.version().protocol_version, network_version, keys)?;
    Ok(network_version)
}

#[cfg(test)]
mod tests;
