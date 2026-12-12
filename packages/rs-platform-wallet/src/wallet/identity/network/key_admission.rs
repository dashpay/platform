//! Platform admission checks for new-identity keys before funding or submitting registration.

use dash_sdk::platform::identity_keys::{check_identity_create_keys, IdentityCreateKeysError};
use dash_sdk::Sdk;
use dpp::identity::IdentityPublicKey;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;

use crate::error::PlatformWalletError;

/// Refuse keys an identity create at `network_version` cannot register (marked pre-dispatch).
pub(crate) fn refuse_keys_the_network_refuses<'a>(
    network_version: u32,
    keys: impl IntoIterator<Item = &'a IdentityPublicKey>,
) -> Result<(), PlatformWalletError> {
    check_identity_create_keys(network_version, keys).map_err(identity_create_keys_refusal)
}

/// Map SDK key-admission errors to pre-dispatch `PlatformWalletError`s.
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

/// Refuse `keys` when an identity create carrying them is not active at `sdk_version`.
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

/// Prove the current network protocol version, check `keys` against it and the SDK version, and
/// return the proved network version.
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
mod tests {
    use dash_sdk::SdkBuilder;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{KeyType, Purpose, SecurityLevel};
    use dpp::util::{ecdsa_p384, ml_dsa_65};
    use dpp::version::PlatformVersion;

    use super::*;
    use crate::error::PaymentDelivery;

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

    fn secp256k1_master() -> IdentityPublicKey {
        key(
            0,
            KeyType::ECDSA_SECP256K1,
            SecurityLevel::MASTER,
            vec![2; 33],
        )
    }

    fn ml_dsa_65_master() -> IdentityPublicKey {
        key(
            0,
            KeyType::ML_DSA_65,
            SecurityLevel::MASTER,
            ml_dsa_65::public_key_from_seed(&[3; 32]),
        )
    }

    fn assert_refused_before_dispatch(result: Result<(), PlatformWalletError>) {
        let error = result.expect_err("expected refusal");
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::NotSent,
            "{error:?}"
        );
    }

    fn sdk_at(sdk_version: u32, network_version: Option<u32>) -> Sdk {
        let sdk = SdkBuilder::new_mock()
            .with_version(PlatformVersion::get(sdk_version).expect("version"))
            .build()
            .expect("mock SDK");
        if let Some(v) = network_version {
            sdk.mock_verified_protocol_version(v).expect("mock SDK");
        }
        sdk
    }

    #[test]
    fn should_refuse_a_secp256k1_master_key_only_from_protocol_version_16() {
        let secp = secp256k1_master();
        assert!(refuse_keys_the_network_refuses(15, [&secp]).is_ok());
        let refused = refuse_keys_the_network_refuses(16, [&secp]);
        assert!(
            matches!(&refused, Err(e) if e.to_string().contains("protocol version 16")),
            "{refused:?}"
        );
        assert_refused_before_dispatch(refused);
        assert!(refuse_keys_the_network_refuses(16, [&ml_dsa_65_master()]).is_ok());
    }

    #[test]
    fn should_refuse_a_key_type_that_does_not_exist_yet_at_the_networks_version() {
        let p384 = key(
            1,
            KeyType::ECDSA_P384,
            SecurityLevel::MEDIUM,
            ecdsa_p384::public_key_from_private_key(&[3; 48]).expect("pubkey"),
        );
        let refused = refuse_keys_the_network_refuses(15, [&secp256k1_master(), &p384]);
        assert!(
            matches!(&refused, Err(e) if e.to_string().contains("active from protocol version 16")),
            "{refused:?}"
        );
        assert_refused_before_dispatch(refused);
    }

    #[test]
    fn should_refuse_a_network_version_this_build_does_not_know() {
        assert!(matches!(
            refuse_keys_the_network_refuses(u32::MAX, [&secp256k1_master()]),
            Err(PlatformWalletError::NetworkProtocolVersionUnsupported { .. })
        ));
    }

    #[test]
    fn should_refuse_keys_the_sdks_version_cannot_carry() {
        let refused = refuse_keys_the_sdk_cannot_build(15, 16, [&ml_dsa_65_master()]);
        assert!(
            matches!(
                &refused,
                Err(e) if matches!(
                    e.dispatched_source(),
                    PlatformWalletError::IdentityKeysNeedNewerSdkVersion {
                        sdk_version: 15,
                        network_version: 16,
                        active_from: 16,
                    }
                )
            ),
            "{refused:?}"
        );
        assert_refused_before_dispatch(refused);
        assert!(refuse_keys_the_sdk_cannot_build(16, 16, [&ml_dsa_65_master()]).is_ok());
        assert!(refuse_keys_the_sdk_cannot_build(15, 15, [&secp256k1_master()]).is_ok());
    }

    #[tokio::test]
    async fn should_check_the_keys_at_the_networks_version_and_at_the_sdks() {
        let latest = PlatformVersion::latest().protocol_version;
        assert_eq!(
            refuse_keys_the_network_refuses_now(
                &sdk_at(latest, Some(latest)),
                [&ml_dsa_65_master()]
            )
            .await
            .expect("admitted"),
            latest
        );
        assert_eq!(
            refuse_keys_the_network_refuses_now(&sdk_at(latest, Some(15)), [&secp256k1_master()])
                .await
                .expect("admitted at 15"),
            15
        );
        let refused =
            refuse_keys_the_network_refuses_now(&sdk_at(latest, Some(15)), [&ml_dsa_65_master()])
                .await
                .map(|_| ());
        assert!(
            matches!(&refused, Err(e) if e.to_string().contains("protocol version 16")),
            "{refused:?}"
        );
        assert_refused_before_dispatch(refused);

        let refused =
            refuse_keys_the_network_refuses_now(&sdk_at(15, Some(latest)), [&ml_dsa_65_master()])
                .await
                .map(|_| ());
        assert!(
            matches!(
                &refused,
                Err(e) if matches!(
                    e.dispatched_source(),
                    PlatformWalletError::IdentityKeysNeedNewerSdkVersion { sdk_version: 15, .. }
                )
            ),
            "{refused:?}"
        );
        assert_refused_before_dispatch(refused);

        let refused =
            refuse_keys_the_network_refuses_now(&sdk_at(latest, None), [&ml_dsa_65_master()])
                .await
                .map(|_| ());
        assert!(
            matches!(&refused, Err(e) if matches!(e.dispatched_source(), PlatformWalletError::Sdk(_))),
            "{refused:?}"
        );
        assert_refused_before_dispatch(refused);
    }
}
