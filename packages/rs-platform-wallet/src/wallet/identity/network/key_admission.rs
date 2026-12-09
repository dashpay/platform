//! The checks the keys of an identity the wallet is about to register pass before the
//! registration costs anything, in one place: the SDK's identity create key check
//! (`dash_sdk::platform::identity_keys`), then the wallet's creation key policy
//! ([`CreationKeyPolicy`]).
//!
//! A registration whose keys Platform refuses costs the payer: an asset-lock-funded one locks
//! Core funds (and a key structure refusal is charged to the lock), an address-funded one is
//! charged to its input addresses. So the keys are checked at the protocol version the network
//! proves now, and at the one the SDK builds the create at, before anything is funded or
//! submitted.

use std::collections::BTreeMap;

use dash_sdk::platform::identity_keys::{
    check_identity_create_keys, check_identity_create_keys_now, IdentityCreateKeysCheck,
    IdentityCreateKeysError,
};
use dash_sdk::Sdk;
use dpp::identity::{IdentityPublicKey, KeyID};

use super::creation_key_policy::{refuse_keys_outside_policy, IdentityCreationKeysError};
use super::CreationKeyPolicy;
use crate::error::PlatformWalletError;

/// The wallet's error for the SDK's refusal of an identity create's keys, marked as made before
/// anything was dispatched: a network version this build has no tables for is
/// [`PlatformWalletError::NetworkProtocolVersionUnsupported`], a network version that could not
/// be proved is the SDK's error ([`PlatformWalletError::Sdk`]), keys the SDK's own version
/// cannot carry [`PlatformWalletError::IdentityKeysNeedNewerSdkVersion`], a key the identity
/// create cannot register as given [`PlatformWalletError::IdentityCreationKeys`], and a refusal
/// by Platform's rules [`PlatformWalletError::InvalidIdentityData`] with the SDK's reason.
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

/// Refuses the keys of a new identity before a registration funds or submits anything: the
/// SDK's check at the protocol version the network proves as of this call
/// (`check_identity_create_keys_now`, one proved query) and at the SDK's own version, with the
/// MASTER key asked for at id 0, by which the wallet finds the identity again; then `policy`.
/// Expiry is judged against the time of the latest block a verified answer showed, which that
/// query has just updated, and against the device clock only when no block time is known.
/// Returns the network's version the keys were checked at: the one this call proved, never one
/// a concurrent answer proved since.
///
/// Refused when that version cannot be proved: the version the network applies is then not
/// known, and the keys cannot be checked. Every refusal is marked as made before anything was
/// dispatched, so a caller that has not funded anything can run again, and a caller holding a
/// lock keeps it for a resume.
pub(crate) async fn refuse_new_identity_keys(
    sdk: &Sdk,
    keys: &BTreeMap<KeyID, IdentityPublicKey>,
    policy: &CreationKeyPolicy,
) -> Result<u32, PlatformWalletError> {
    let check = check_identity_create_keys_now(sdk, keys, true)
        .await
        .map_err(identity_create_keys_refusal)?;
    refuse_keys_outside_policy(keys, policy, check.now_ms)?;
    Ok(check.network_version)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::PaymentDelivery;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::identity_public_key::v1::IdentityPublicKeyV1;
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

    fn keys(keys: &[&IdentityPublicKey]) -> BTreeMap<KeyID, IdentityPublicKey> {
        keys.iter().map(|key| (key.id(), (*key).clone())).collect()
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

    /// The policy that takes a MASTER key alone, so a test reaches the SDK's checks.
    fn master_only() -> CreationKeyPolicy {
        CreationKeyPolicy {
            allow_missing_levels: vec![SecurityLevel::CRITICAL, SecurityLevel::HIGH],
            ..CreationKeyPolicy::default()
        }
    }

    fn assert_refused_before_dispatch<T: std::fmt::Debug>(result: Result<T, PlatformWalletError>) {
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
        let secp256k1 = keys(&[&secp256k1_master()]);
        assert!(refuse_keys_the_network_refuses(&secp256k1, 15, 15).is_ok());
        let refused = refuse_keys_the_network_refuses(&secp256k1, 16, 16);
        assert!(
            matches!(&refused, Err(error) if error.to_string().contains("protocol version 16")),
            "{refused:?}"
        );
        assert_refused_before_dispatch(refused);

        assert!(refuse_keys_the_network_refuses(&keys(&[&ml_dsa_65_master()]), 16, 16).is_ok());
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
        let refused = refuse_keys_the_network_refuses(&keys(&[&secp256k1_master(), &p384]), 15, 15);
        assert!(
            matches!(&refused, Err(error) if error.to_string().contains("active from protocol version 16")),
            "{refused:?}"
        );
        assert_refused_before_dispatch(refused);
    }

    /// A version this build does not know is refused, before anything was dispatched.
    #[test]
    fn should_refuse_a_network_version_this_build_does_not_know() {
        let refused =
            refuse_keys_the_network_refuses(&keys(&[&secp256k1_master()]), u32::MAX, u32::MAX);
        assert!(matches!(
            refused,
            Err(PlatformWalletError::NetworkProtocolVersionUnsupported { .. })
        ));
    }

    /// Keys the network admits are refused when the SDK builds below the version they are
    /// active from: an `ML_DSA_65` key needs 16, so an SDK at 15 cannot carry it.
    #[test]
    fn should_refuse_keys_the_sdks_version_cannot_carry() {
        let refused = refuse_keys_the_network_refuses(&keys(&[&ml_dsa_65_master()]), 16, 15);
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
        let check = |sdk: Sdk, key: IdentityPublicKey| async move {
            refuse_new_identity_keys(&sdk, &keys(&[&key]), &master_only()).await
        };
        assert_eq!(
            check(sdk_at(latest, Some(latest)), ml_dsa_65_master())
                .await
                .expect("admitted"),
            latest
        );

        // The version returned is the one the keys were checked at, the network's, though the
        // SDK builds at a newer one: a classical master key passes at 15, a post-quantum one is
        // refused there.
        assert_eq!(
            check(sdk_at(latest, Some(15)), secp256k1_master())
                .await
                .expect("admitted at 15"),
            15
        );
        let refused = check(sdk_at(latest, Some(15)), ml_dsa_65_master()).await;
        assert!(
            matches!(&refused, Err(error) if error.to_string().contains("protocol version 16")),
            "{refused:?}"
        );
        assert_refused_before_dispatch(refused);

        let refused = check(sdk_at(15, Some(latest)), ml_dsa_65_master()).await;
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

        let refused = check(sdk_at(latest, None), ml_dsa_65_master()).await;
        assert!(
            matches!(
                &refused,
                Err(error) if matches!(error.dispatched_source(), PlatformWalletError::Sdk(_))
            ),
            "{refused:?}"
        );
        assert_refused_before_dispatch(refused);
    }

    /// The policy runs with the SDK's check: the default refuses a MASTER key alone.
    #[tokio::test]
    async fn should_hold_the_keys_to_the_policy_after_the_sdks_check() {
        let latest = dpp::version::PlatformVersion::latest().protocol_version;
        let refused = refuse_new_identity_keys(
            &sdk_at(latest, Some(latest)),
            &keys(&[&ml_dsa_65_master()]),
            &CreationKeyPolicy::default(),
        )
        .await;
        assert!(
            matches!(
                &refused,
                Err(error) if matches!(
                    error.dispatched_source(),
                    PlatformWalletError::IdentityCreationKeys(
                        IdentityCreationKeysError::MissingAuthenticationKey {
                            security_level: SecurityLevel::CRITICAL
                        }
                    )
                )
            ),
            "{refused:?}"
        );
        assert_refused_before_dispatch(refused);
    }

    /// The SDK's refusals of a key the create cannot register as given reach the caller as
    /// the wallet's typed key errors.
    #[test]
    fn should_map_the_sdks_key_refusals_to_the_wallets_typed_errors() {
        let cases = [
            (
                IdentityCreateKeysError::KeyIdMismatch {
                    map_key: 2,
                    key_id: 1,
                },
                IdentityCreationKeysError::KeyIdMismatch {
                    map_key: 2,
                    key_id: 1,
                },
            ),
            (
                IdentityCreateKeysError::MasterKeyNotAtZero,
                IdentityCreationKeysError::MasterKeyNotAtZero,
            ),
            (
                IdentityCreateKeysError::DisabledKey { key_id: 1 },
                IdentityCreationKeysError::DisabledKey { key_id: 1 },
            ),
            (
                IdentityCreateKeysError::AlreadyExpired {
                    key_id: 1,
                    expires_at: 5,
                    now_ms: 5,
                },
                IdentityCreationKeysError::ExpiredKey { key_id: 1 },
            ),
        ];
        for (sdk, wallet) in cases {
            let error = identity_create_keys_refusal(sdk);
            assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
            assert!(
                matches!(
                    error.dispatched_source(),
                    PlatformWalletError::IdentityCreationKeys(refused) if *refused == wallet
                ),
                "{error:?}"
            );
        }
    }

    /// Expiry is judged by the latest verified block time: a key valid by the device clock is
    /// refused once a verified block shows it expired, and the policy's margin counts from that
    /// block time too.
    #[tokio::test]
    async fn should_judge_expiry_by_the_latest_verified_block_time() {
        let latest = dpp::version::PlatformVersion::latest().protocol_version;
        let block_time_ms = 4_000_000_000_000;
        let sdk = sdk_at(latest, Some(latest));
        sdk.mock_verified_block_time_ms(block_time_ms)
            .expect("a mock SDK");
        let IdentityPublicKey::V0(high) = key(
            1,
            KeyType::ML_DSA_65,
            SecurityLevel::HIGH,
            ml_dsa_65::public_key_from_seed(&[4; 32]),
        ) else {
            panic!("a version 0 key");
        };
        let expiring = |expires_at| -> IdentityPublicKey {
            IdentityPublicKeyV1::from_v0_with_limits(high.clone(), None, Some(expires_at)).into()
        };
        let policy = master_only();
        let margin_ms = policy.expiry_margin.as_millis() as u64;

        let expired = expiring(block_time_ms);
        let refused =
            refuse_new_identity_keys(&sdk, &keys(&[&ml_dsa_65_master(), &expired]), &policy).await;
        assert!(
            matches!(
                &refused,
                Err(error) if matches!(
                    error.dispatched_source(),
                    PlatformWalletError::IdentityCreationKeys(
                        IdentityCreationKeysError::ExpiredKey { key_id: 1 }
                    )
                )
            ),
            "{refused:?}"
        );

        let too_soon = expiring(block_time_ms + margin_ms);
        let refused =
            refuse_new_identity_keys(&sdk, &keys(&[&ml_dsa_65_master(), &too_soon]), &policy).await;
        assert!(
            matches!(
                &refused,
                Err(error) if matches!(
                    error.dispatched_source(),
                    PlatformWalletError::IdentityCreationKeys(
                        IdentityCreationKeysError::ExpiresWithinMargin { key_id: 1 }
                    )
                )
            ),
            "{refused:?}"
        );

        let later = expiring(block_time_ms + margin_ms + 1);
        refuse_new_identity_keys(&sdk, &keys(&[&ml_dsa_65_master(), &later]), &policy)
            .await
            .expect("valid past the margin");
    }
}
