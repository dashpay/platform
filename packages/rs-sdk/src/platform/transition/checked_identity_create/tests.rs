use super::CheckedIdentityCreate;
use crate::platform::identity_keys::{check_added_key_limits_now, IdentityCreateKeysError};
use crate::{Error, Sdk, SdkBuilder};
use dpp::consensus::state::identity::identity_public_key_limit_not_set_error::KeyLimit;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::prelude::Identifier;
use dpp::util::{ecdsa_p384, ml_dsa_65, slh_dsa_sha2_128s};
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use test_case::test_case;

/// A mock SDK that builds at the latest protocol version, on a network a verified answer
/// showed at `network`, or that no verified answer has shown anything of.
fn sdk_on(network: Option<u32>) -> Sdk {
    let sdk = SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .expect("a mock SDK");
    if let Some(network) = network {
        sdk.mock_verified_protocol_version(network)
            .expect("a mock SDK takes a verified version");
    }
    sdk
}

/// A new identity with one AUTHENTICATION MASTER key of `key_type`.
fn identity_with_master_key(key_type: KeyType) -> Identity {
    let data = match key_type {
        KeyType::SLH_DSA_SHA2_128S => slh_dsa_sha2_128s::public_key_from_seed(&[3; 32]),
        KeyType::ECDSA_HASH160 => vec![2; 20],
        _ => vec![2; 33],
    };
    let key: IdentityPublicKey = IdentityPublicKeyV0 {
        id: 0,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::MASTER,
        contract_bounds: None,
        key_type,
        read_only: false,
        data: data.into(),
        disabled_at: None,
    }
    .into();
    Identity::V0(IdentityV0 {
        id: Identifier::default(),
        public_keys: [(0, key)].into(),
        balance: 0,
        revision: 0,
    })
}

/// From protocol version 16 Platform refuses a new master key of a classical type other than
/// ECDSA_SECP256K1 and charges the payer for the refusal: the check refuses it first, at the
/// version the network proves. An ECDSA_SECP256K1 master key is still taken there.
#[tokio::test]
async fn should_refuse_a_hash160_master_key_on_a_network_at_protocol_version_16() {
    let sdk = sdk_on(Some(16));
    let identity = identity_with_master_key(KeyType::ECDSA_HASH160);
    let refused = CheckedIdentityCreate::check_now(&sdk, &identity).await;
    assert!(
        matches!(
            refused,
            Err(IdentityCreateKeysError::Refused { network: 16, .. })
        ),
        "{refused:?}"
    );

    let secp256k1 = identity_with_master_key(KeyType::ECDSA_SECP256K1);
    CheckedIdentityCreate::check_now(&sdk, &secp256k1)
        .await
        .expect("an ECDSA_SECP256K1 master key is still taken at 16");
}

/// The network's version decides, not the SDK's: an SDK that builds at the latest version
/// takes a classical master key while the network runs 15, and refuses a key type that starts
/// at 16 there.
#[tokio::test]
async fn should_check_at_the_networks_proved_version_not_the_sdks() {
    let sdk = sdk_on(Some(15));
    assert!(sdk.version().protocol_version > 15);

    let classical = identity_with_master_key(KeyType::ECDSA_SECP256K1);
    let checked = CheckedIdentityCreate::check_now(&sdk, &classical)
        .await
        .expect("a classical master key is taken at 15");
    assert!(std::ptr::eq(checked.identity(), &classical));

    let post_quantum = identity_with_master_key(KeyType::SLH_DSA_SHA2_128S);
    let refused = CheckedIdentityCreate::check_now(&sdk, &post_quantum).await;
    assert!(
        matches!(
            refused,
            Err(IdentityCreateKeysError::NotActive {
                active_from: 16,
                network: 15
            })
        ),
        "{refused:?}"
    );

    let sdk = sdk_on(Some(16));
    CheckedIdentityCreate::check_now(&sdk, &post_quantum)
        .await
        .expect("an SLH_DSA_SHA2_128S master key is taken at 16");
}

/// With no proved version the keys cannot be checked, so nothing goes ahead: a mock SDK with no
/// verified version is refused as a version that could not be proved, not let through.
#[tokio::test]
async fn should_refuse_when_the_networks_version_cannot_be_proved() {
    let sdk = sdk_on(None);
    let identity = identity_with_master_key(KeyType::SLH_DSA_SHA2_128S);
    let refused = CheckedIdentityCreate::check_now(&sdk, &identity).await;
    assert!(
        matches!(
            &refused,
            Err(IdentityCreateKeysError::NetworkVersion(error)) if matches!(**error, Error::Config(_))
        ),
        "{refused:?}"
    );
}

#[tokio::test]
async fn should_check_temporary_bounds_before_creating_an_identity() {
    let version = PlatformVersion::latest();
    let sdk = sdk_on(Some(version.protocol_version));
    let now = 1_800_000_000_000;
    let latest = now
        + version
            .system_limits
            .max_temporary_classical_key_lifetime_ms
            .unwrap();
    sdk.mock_verified_block_time(now).unwrap();
    let mut identity = identity_with_master_key(KeyType::SLH_DSA_SHA2_128S);
    // An ECDSA_P384 key above MEDIUM may be added only with an expiry, so it is a temporary
    // classical key. An ECDSA_SECP256K1 key may be added without one and is not.
    let key = IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id: 1,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::HIGH,
        key_type: KeyType::ECDSA_P384,
        data: ecdsa_p384::public_key_from_private_key(&[3; 48])
            .unwrap()
            .into(),
        ..Default::default()
    });
    identity.add_public_key(key.clone().with_limits(Some(10), Some(latest)));
    let no_time = sdk_on(Some(version.protocol_version));
    assert!(matches!(
        CheckedIdentityCreate::check_now(&no_time, &identity).await,
        Err(IdentityCreateKeysError::NetworkVersion(source)) if source.to_string().contains("proved no block time")
    ));
    CheckedIdentityCreate::check_now(&sdk, &identity)
        .await
        .unwrap();
    for expiry in [now, now - 1] {
        identity.add_public_key(key.clone().with_limits(Some(10), Some(expiry)));
        let Err(IdentityCreateKeysError::Refused { error, .. }) =
            CheckedIdentityCreate::check_now(&sdk, &identity).await
        else {
            panic!("expected a refusal for expiry {expiry}")
        };
        assert!(
            matches!(*error, ConsensusError::StateError(StateError::IdentityPublicKeyAlreadyExpiredError(e))
            if e.public_key_id() == 1 && e.expires_at() == expiry && e.block_time_ms() == now)
        );
    }
    identity.add_public_key(key.with_limits(Some(10), Some(latest + 1)));
    let refusal = CheckedIdentityCreate::check_now(&sdk, &identity)
        .await
        .unwrap_err();
    let IdentityCreateKeysError::Refused { error, .. } = refusal else {
        panic!("{refusal}")
    };
    assert!(
        matches!(*error, ConsensusError::StateError(StateError::TemporaryIdentityPublicKeyLimitExceededError(e))
        if e.public_key_id() == 1 && e.limit() == KeyLimit::Expiry && e.maximum() == latest)
    );
    sdk.mock_verified_block_time(now + 1).unwrap();
    CheckedIdentityCreate::check_now(&sdk, &identity)
        .await
        .unwrap();
}

fn session_key(key_type: KeyType, security_level: SecurityLevel) -> IdentityPublicKey {
    let data = match key_type {
        KeyType::ECDSA_P384 => ecdsa_p384::public_key_from_private_key(&[3; 48]).unwrap(),
        KeyType::ML_DSA_65 => ml_dsa_65::public_key_from_seed(&[4; 32]),
        _ => vec![3; 33],
    };
    IdentityPublicKey::V0(IdentityPublicKeyV0 {
        id: 1,
        purpose: Purpose::AUTHENTICATION,
        security_level,
        key_type,
        data: data.into(),
        ..Default::default()
    })
}

#[tokio::test]
async fn should_refuse_an_expiring_key_before_protocol_version_14() {
    let mut identity = identity_with_master_key(KeyType::ECDSA_SECP256K1);
    let key = session_key(KeyType::ECDSA_SECP256K1, SecurityLevel::HIGH);
    identity.add_public_key(key.with_limits(None, Some(100)));
    let sdk = sdk_on(Some(13));
    sdk.mock_verified_block_time(100).unwrap();
    assert!(matches!(
        CheckedIdentityCreate::check_now(&sdk, &identity).await,
        Err(IdentityCreateKeysError::NotActive {
            active_from: 14,
            network: 13
        })
    ));
}

#[test_case(14, KeyType::ECDSA_SECP256K1, SecurityLevel::HIGH; "pv14 secp256k1")]
#[test_case(15, KeyType::ECDSA_SECP256K1, SecurityLevel::HIGH; "pv15 secp256k1")]
#[test_case(PlatformVersion::latest().protocol_version, KeyType::ECDSA_SECP256K1, SecurityLevel::HIGH; "secp256k1 high")]
#[test_case(PlatformVersion::latest().protocol_version, KeyType::ECDSA_P384, SecurityLevel::MEDIUM; "p384 medium")]
#[test_case(PlatformVersion::latest().protocol_version, KeyType::ML_DSA_65, SecurityLevel::HIGH; "ml dsa 65")]
#[tokio::test]
async fn should_check_expiry_on_create_even_without_temporary_bounds(
    network: u32,
    key_type: KeyType,
    level: SecurityLevel,
) {
    let key = session_key(key_type, level);
    let mut identity = identity_with_master_key(if network <= 15 {
        KeyType::ECDSA_SECP256K1
    } else {
        KeyType::SLH_DSA_SHA2_128S
    });
    let sdk = sdk_on(Some(network));
    identity.add_public_key(key.clone().with_limits(None, Some(u64::MAX)));
    CheckedIdentityCreate::check_now(&sdk, &identity)
        .await
        .unwrap();
    sdk.mock_verified_block_time(100).unwrap();
    CheckedIdentityCreate::check_now(&sdk, &identity)
        .await
        .unwrap();
    identity.add_public_key(key.with_limits(None, Some(100)));
    let Err(IdentityCreateKeysError::Refused { error, .. }) =
        CheckedIdentityCreate::check_now(&sdk, &identity).await
    else {
        panic!("expected an expired key refusal at protocol version {network}")
    };
    assert!(
        matches!(*error, ConsensusError::StateError(StateError::IdentityPublicKeyAlreadyExpiredError(e))
            if e.public_key_id() == 1 && e.expires_at() == 100 && e.block_time_ms() == 100)
    );
}

#[test_case(14, KeyType::ECDSA_SECP256K1, SecurityLevel::HIGH; "pv14 secp256k1")]
#[test_case(15, KeyType::ECDSA_SECP256K1, SecurityLevel::HIGH; "pv15 secp256k1")]
#[test_case(PlatformVersion::latest().protocol_version, KeyType::ECDSA_SECP256K1, SecurityLevel::HIGH; "secp256k1 high")]
#[test_case(PlatformVersion::latest().protocol_version, KeyType::ECDSA_P384, SecurityLevel::MEDIUM; "p384 medium")]
#[test_case(PlatformVersion::latest().protocol_version, KeyType::ML_DSA_65, SecurityLevel::HIGH; "ml dsa 65")]
#[tokio::test]
async fn should_check_expiry_on_addition_even_without_temporary_bounds(
    network: u32,
    key_type: KeyType,
    level: SecurityLevel,
) {
    let key = session_key(key_type, level);
    let sdk = sdk_on(Some(network));
    sdk.mock_verified_block_time(100).unwrap();
    let expired = key.with_limits(None, Some(100));
    let error = check_added_key_limits_now(&sdk, &[expired])
        .await
        .unwrap_err();
    assert!(
        matches!(error.consensus_error(), Some(ConsensusError::StateError(StateError::IdentityPublicKeyAlreadyExpiredError(e)))
            if e.public_key_id() == 1 && e.expires_at() == 100 && e.block_time_ms() == 100),
        "{error:?}"
    );
}

/// Refused with no query: this SDK knows no network version to check limits at.
#[tokio::test]
async fn should_refuse_adding_a_disabled_key_before_asking_the_network() {
    let mut key = session_key(KeyType::ML_DSA_65, SecurityLevel::HIGH);
    key.set_disabled_at(1);

    let error = check_added_key_limits_now(&sdk_on(None), &[key])
        .await
        .unwrap_err();

    assert!(
        matches!(&error, Error::Protocol(ProtocolError::PublicKeyIsDisabledError(e)) if e.public_key_id() == 1),
        "{error:?}"
    );
}
