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
        refuse_keys_the_network_refuses_now(&sdk_at(latest, Some(latest)), [&ml_dsa_65_master()])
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

    let refused = refuse_keys_the_network_refuses_now(&sdk_at(latest, None), [&ml_dsa_65_master()])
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
