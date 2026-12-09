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
mod tests {
    use super::*;
    use crate::error::PaymentDelivery;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{KeyType, Purpose, SecurityLevel};
    use dpp::util::{ecdsa_p384, ml_dsa_65};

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

    fn assert_refused_before_dispatch(result: Result<(), PlatformWalletError>) {
        let error = result.expect_err("expected a refusal");
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::NotSent,
            "{error:?}"
        );
    }

    /// The wallet's secp256k1 master key passes at protocol version 15 and is refused at the
    /// latest, before anything is funded. A post-quantum master key passes there.
    #[test]
    fn should_refuse_a_secp256k1_master_key_only_from_protocol_version_16() {
        let secp256k1 = secp256k1_master();
        assert!(refuse_keys_the_network_refuses(15, [&secp256k1]).is_ok());
        let refused = refuse_keys_the_network_refuses(16, [&secp256k1]);
        assert!(
            matches!(&refused, Err(error) if error.to_string().contains("protocol version 16")),
            "{refused:?}"
        );
        assert_refused_before_dispatch(refused);

        assert!(refuse_keys_the_network_refuses(16, [&ml_dsa_65_master()]).is_ok());
    }

    /// A key of a type that starts at protocol version 16 is refused at 15, though its key set
    /// passes the key structure check there: a transition carrying it is not active before 16.
    #[test]
    fn should_refuse_a_key_type_that_does_not_exist_yet_at_the_networks_version() {
        let p384 = key(
            1,
            KeyType::ECDSA_P384,
            SecurityLevel::MEDIUM,
            ecdsa_p384::public_key_from_private_key(&[3; 48]).expect("expected a public key"),
        );
        let secp256k1 = secp256k1_master();
        let refused = refuse_keys_the_network_refuses(15, [&secp256k1, &p384]);
        assert!(
            matches!(&refused, Err(error) if error.to_string().contains("active from protocol version 16")),
            "{refused:?}"
        );
        assert_refused_before_dispatch(refused);
    }

    /// A version this build does not know is refused, before anything was dispatched.
    #[test]
    fn should_refuse_a_network_version_this_build_does_not_know() {
        let refused = refuse_keys_the_network_refuses(u32::MAX, [&secp256k1_master()]);
        assert!(matches!(
            refused,
            Err(PlatformWalletError::NetworkProtocolVersionUnsupported { .. })
        ));
    }

    fn ml_dsa_65_master() -> IdentityPublicKey {
        key(
            0,
            KeyType::ML_DSA_65,
            SecurityLevel::MASTER,
            ml_dsa_65::public_key_from_seed(&[3; 32]),
        )
    }

    /// Keys the network admits are refused when the SDK builds below the version they are
    /// active from: an `ML_DSA_65` key needs 16, so an SDK at 15 cannot carry it, whatever the
    /// network runs. A classical key is active at both.
    #[test]
    fn should_refuse_keys_the_sdks_version_cannot_carry() {
        let refused = refuse_keys_the_sdk_cannot_build(15, 16, [&ml_dsa_65_master()]);
        assert!(
            matches!(
                &refused,
                Err(error) if matches!(
                    error.dispatched_source(),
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

    /// A mock SDK that builds at `sdk_version` on a network a verified answer showed at
    /// `network_version`, or at none.
    fn sdk_at(sdk_version: u32, network_version: Option<u32>) -> Sdk {
        let sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(dpp::version::PlatformVersion::get(sdk_version).expect("a version"))
            .build()
            .expect("a mock SDK");
        if let Some(network_version) = network_version {
            sdk.mock_verified_protocol_version(network_version)
                .expect("a mock SDK");
        }
        sdk
    }

    /// The check before funding proves the network's version the way a new identity's keys are
    /// decided (`Sdk::network_protocol_version_now`) and returns it; it refuses keys the
    /// network admits when an SDK pinned below them would build the create, and refuses
    /// anything when no version can be proved, all before anything was dispatched.
    #[tokio::test]
    async fn should_check_the_keys_at_the_networks_version_and_at_the_sdks() {
        let latest = dpp::version::PlatformVersion::latest().protocol_version;
        assert_eq!(
            refuse_keys_the_network_refuses_now(
                &sdk_at(latest, Some(latest)),
                [&ml_dsa_65_master()]
            )
            .await
            .expect("admitted"),
            latest
        );

        // The version returned is the one the keys were checked at, the network's, though the
        // SDK builds at a newer one: a classical master key passes at 15, a post-quantum one is
        // refused there.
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
            matches!(&refused, Err(error) if error.to_string().contains("protocol version 16")),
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
                Err(error) if matches!(
                    error.dispatched_source(),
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
            matches!(
                &refused,
                Err(error) if matches!(error.dispatched_source(), PlatformWalletError::Sdk(_))
            ),
            "{refused:?}"
        );
        assert_refused_before_dispatch(refused);
    }
}
