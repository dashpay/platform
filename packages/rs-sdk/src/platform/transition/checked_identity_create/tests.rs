use super::CheckedIdentityCreate;
use crate::platform::identity_keys::IdentityCreateKeysError;
use crate::{Error, Sdk, SdkBuilder};
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::prelude::Identifier;
use dpp::util::ml_dsa_65;
use dpp::version::PlatformVersion;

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
        KeyType::ML_DSA_65 => ml_dsa_65::public_key_from_seed(&[3; 32]),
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

/// From protocol version 16 Platform refuses a new classical master key and charges the payer
/// for the refusal: the check refuses it first, at the version the network proves.
#[tokio::test]
async fn should_refuse_a_classical_master_key_on_a_network_at_protocol_version_16() {
    let sdk = sdk_on(Some(16));
    let identity = identity_with_master_key(KeyType::ECDSA_SECP256K1);
    let refused = CheckedIdentityCreate::check_now(&sdk, &identity).await;
    assert!(
        matches!(
            refused,
            Err(IdentityCreateKeysError::Refused { network: 16, .. })
        ),
        "{refused:?}"
    );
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

    let post_quantum = identity_with_master_key(KeyType::ML_DSA_65);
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
        .expect("an ML_DSA_65 master key is taken at 16");
}

/// With no proved version the keys cannot be checked, so nothing goes ahead: a mock SDK with no
/// verified version is refused as a version that could not be proved, not let through.
#[tokio::test]
async fn should_refuse_when_the_networks_version_cannot_be_proved() {
    let sdk = sdk_on(None);
    let identity = identity_with_master_key(KeyType::ML_DSA_65);
    let refused = CheckedIdentityCreate::check_now(&sdk, &identity).await;
    assert!(
        matches!(
            &refused,
            Err(IdentityCreateKeysError::NetworkVersion(error)) if matches!(**error, Error::Config(_))
        ),
        "{refused:?}"
    );
}
