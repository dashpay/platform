//! Platform's key structure check, run by the wallet on the keys of an identity it is about to
//! register, before the registration costs anything.
//!
//! A registration whose keys Platform refuses is charged: an asset-lock-funded one to its
//! asset lock, an address-funded one to its input addresses. From protocol version 16 Platform
//! refuses the classical keys a new identity can no longer register, so the wallet checks the
//! keys before it funds or submits a registration.

use dash_sdk::Sdk;
use dpp::identity::IdentityPublicKey;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::version::PlatformVersion;

use crate::error::PlatformWalletError;

/// Refuses keys that Platform's key structure check of `network_version` refuses in an identity
/// create. `network_version` is the protocol version the network last proved; with none, the
/// keys are not checked: the version the network applies is not known, and guessing it (the
/// SDK's own version, say) could refuse keys the network accepts. A version this build has no
/// tables for is refused, as the keys cannot be checked.
pub(crate) fn refuse_keys_the_network_refuses<'a>(
    network_version: Option<u32>,
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
) -> Result<(), PlatformWalletError> {
    let Some(network_version) = network_version else {
        return Ok(());
    };
    let platform_version = PlatformVersion::get(network_version).map_err(|_| {
        PlatformWalletError::NetworkProtocolVersionUnsupported {
            network: network_version,
            latest_supported: PlatformVersion::latest().protocol_version,
        }
    })?;
    let keys: Vec<IdentityPublicKeyInCreation> = keys
        .into_iter()
        .map(IdentityPublicKeyInCreation::from)
        .collect();
    let result = IdentityPublicKeyInCreation::validate_identity_public_keys_structure(
        &keys,
        true,
        platform_version,
    )
    .map_err(|e| {
        PlatformWalletError::InvalidIdentityData(format!("could not check the identity keys: {e}"))
    })?;
    match result.errors.first() {
        None => Ok(()),
        Some(error) => Err(PlatformWalletError::InvalidIdentityData(format!(
            "Platform at protocol version {network_version} would refuse these identity keys: \
             {error}"
        ))),
    }
}

/// [`refuse_keys_the_network_refuses`] at the protocol version `sdk` last proved. With
/// `refresh`, the SDK first asks the network for its current version (a proved query), so the
/// check does not rest on a version learned long ago; a failed refresh leaves the last proved
/// one.
pub(crate) async fn refuse_keys_the_network_refuses_now<'a>(
    sdk: &Sdk,
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
    refresh: bool,
) -> Result<(), PlatformWalletError> {
    if refresh {
        // Never fails: a refresh that could not reach the network keeps the last proved version.
        let _ = sdk.refresh_protocol_version().await;
    }
    refuse_keys_the_network_refuses(sdk.protocol_version_info().verified_version, keys)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{KeyType, Purpose, SecurityLevel};
    use dpp::util::ml_dsa_65;

    fn master_key(key_type: KeyType, data: Vec<u8>) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id: 0,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::MASTER,
            contract_bounds: None,
            key_type,
            read_only: false,
            data: data.into(),
            disabled_at: None,
        }
        .into()
    }

    /// The wallet's secp256k1 master key passes the check of protocol version 15 and is refused
    /// by that of the latest, before anything is funded. A post-quantum master key passes it.
    #[test]
    fn should_refuse_a_secp256k1_master_key_only_from_protocol_version_16() {
        let secp256k1 = master_key(KeyType::ECDSA_SECP256K1, vec![2; 33]);
        assert!(refuse_keys_the_network_refuses(Some(15), [&secp256k1]).is_ok());
        assert!(matches!(
            refuse_keys_the_network_refuses(Some(16), [&secp256k1]),
            Err(PlatformWalletError::InvalidIdentityData(message))
                if message.contains("protocol version 16")
        ));

        let ml_dsa_65 = master_key(
            KeyType::ML_DSA_65,
            ml_dsa_65::public_key_from_seed(&[3; 32]),
        );
        assert!(refuse_keys_the_network_refuses(Some(16), [&ml_dsa_65]).is_ok());
    }

    /// With no proved network version the keys are not checked: guessing a version could
    /// refuse keys the network accepts. A version this build does not know is refused.
    #[test]
    fn should_check_nothing_without_a_proved_version_and_refuse_an_unknown_one() {
        let secp256k1 = master_key(KeyType::ECDSA_SECP256K1, vec![2; 33]);
        assert!(refuse_keys_the_network_refuses(None, [&secp256k1]).is_ok());
        assert!(matches!(
            refuse_keys_the_network_refuses(Some(u32::MAX), [&secp256k1]),
            Err(PlatformWalletError::NetworkProtocolVersionUnsupported { .. })
        ));
    }
}
