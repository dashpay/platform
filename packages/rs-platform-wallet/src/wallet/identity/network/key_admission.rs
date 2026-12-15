//! Platform's admission rules for the keys of an identity the wallet is about to register,
//! checked before the registration costs anything.

use dash_sdk::platform::identity_keys::{check_identity_create_keys, IdentityCreateKeysError};
use dash_sdk::Sdk;
use dpp::identity::IdentityPublicKey;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;

use crate::error::PlatformWalletError;

pub(crate) fn refuse_keys_the_network_refuses<'a>(
    network_version: u32,
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
) -> Result<(), PlatformWalletError> {
    check_identity_create_keys(network_version, keys).map_err(identity_create_keys_refusal)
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
