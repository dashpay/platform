use super::*;
use crate::error::PaymentDelivery;
use crate::wallet::identity::network::new_identity_takes_classical_dashpay_keys;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::SecurityLevel;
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

/// A secp256k1 public key the wallet derives, at identity key `index` of a fixed seed.
fn secp256k1_point(index: u32) -> Vec<u8> {
    let master =
        key_wallet::bip32::ExtendedPrivKey::new_master(key_wallet::Network::Testnet, &[7; 64])
            .expect("a master key");
    crate::wallet::identity::network::identity_handle::derive_ecdsa_identity_auth_keypair_from_master(
        &master,
        key_wallet::Network::Testnet,
        0,
        index,
    )
    .expect("a key")
    .public_key
    .to_vec()
}

/// DashPay's `contactRequest` bounds, those of the classical DashPay pair.
fn contact_request_bounds() -> Option<ContractBounds> {
    Some(ContractBounds::SingleContractDocumentType {
        id: SystemDataContract::Dashpay.id(),
        document_type_name: "contactRequest".to_string(),
    })
}

/// A MEDIUM key of `key_type` for `purpose` at `id`, with `bounds`.
fn medium_key(
    id: KeyID,
    key_type: KeyType,
    purpose: Purpose,
    bounds: Option<ContractBounds>,
    data: Vec<u8>,
) -> IdentityPublicKey {
    IdentityPublicKeyV0 {
        id,
        purpose,
        security_level: SecurityLevel::MEDIUM,
        contract_bounds: bounds,
        key_type,
        read_only: false,
        data: data.into(),
        disabled_at: None,
    }
    .into()
}

/// The classical DashPay pair at key ids 4 and 5, as the hosts register it after a new
/// identity's four keys.
fn classical_dashpay_pair() -> [IdentityPublicKey; 2] {
    [
        medium_key(
            4,
            KeyType::ECDSA_SECP256K1,
            Purpose::ENCRYPTION,
            contact_request_bounds(),
            secp256k1_point(4),
        ),
        medium_key(
            5,
            KeyType::ECDSA_SECP256K1,
            Purpose::DECRYPTION,
            contact_request_bounds(),
            secp256k1_point(5),
        ),
    ]
}

/// The newest protocol version without the key exchange contract.
fn before_key_exchanges() -> u32 {
    let latest = PlatformVersion::latest().protocol_version;
    (1..latest)
        .rev()
        .find(|version| !network_has_key_exchanges_at(*version).expect("a known version"))
        .expect("a version before key exchanges")
}

fn assert_refuses_the_pair(
    result: Result<(), PlatformWalletError>,
    key_ids: &[KeyID],
    network_version: u32,
) {
    assert!(
        matches!(
            &result,
            Err(error) if matches!(
                error.dispatched_source(),
                PlatformWalletError::NewIdentityClassicalDashPayKeys {
                    key_ids: refused,
                    network_version: version,
                } if refused == key_ids && *version == network_version
            )
        ),
        "{result:?}"
    );
    assert_refused_before_dispatch(result);
}

/// Where the network has the key exchange contract, a new identity's classical DashPay pair is
/// refused before anything is funded, naming its keys, and the message says to register without
/// them. Below that version the same keys pass: there the pair is how DashPay works.
#[test]
fn should_refuse_the_classical_dashpay_pair_only_where_the_network_has_key_exchanges() {
    let latest = PlatformVersion::latest().protocol_version;
    assert!(network_has_key_exchanges_at(latest).expect("a known version"));
    let [encryption, decryption] = classical_dashpay_pair();
    let keys = [ml_dsa_65_master(), encryption.clone(), decryption.clone()];

    let refused = refuse_classical_dashpay_keys(latest, &keys);
    assert!(
        matches!(&refused, Err(error) if error.to_string().contains("register the identity without them")),
        "{refused:?}"
    );
    assert_refuses_the_pair(refused, &[4, 5], latest);
    // One key of the pair is refused as well.
    assert_refuses_the_pair(
        refuse_classical_dashpay_keys(latest, [&ml_dsa_65_master(), &decryption]),
        &[5],
        latest,
    );

    let before = before_key_exchanges();
    assert!(refuse_classical_dashpay_keys(before, &keys).is_ok());
    assert!(refuse_classical_dashpay_keys(latest, [&ml_dsa_65_master()]).is_ok());
}

/// The answer a host asks before adding the pair ([`new_identity_takes_classical_dashpay_keys`])
/// and the refusal of the pair apply one rule: the pair is refused exactly where a new identity
/// does not take it.
#[test]
fn should_refuse_the_classical_dashpay_pair_exactly_where_a_new_identity_does_not_take_it() {
    let [encryption, decryption] = classical_dashpay_pair();
    let keys = [ml_dsa_65_master(), encryption, decryption];
    for network_version in [
        before_key_exchanges(),
        PlatformVersion::latest().protocol_version,
    ] {
        assert_eq!(
            refuse_classical_dashpay_keys(network_version, &keys).is_ok(),
            new_identity_takes_classical_dashpay_keys(network_version).expect("a known version"),
            "protocol version {network_version}"
        );
    }
}

/// Only the classical pair is refused: a secp256k1 ENCRYPTION key unbound or bound to another
/// document type or contract, a secp256k1 AUTHENTICATION key bound to `contactRequest`, and
/// the key a key exchange is written to all pass where the network has key exchanges.
#[test]
fn should_refuse_only_the_classical_dashpay_pair() {
    let latest = PlatformVersion::latest().protocol_version;
    let other_contract = Some(ContractBounds::SingleContractDocumentType {
        id: SystemDataContract::DPNS.id(),
        document_type_name: "contactRequest".to_string(),
    });
    let other_document_type = Some(ContractBounds::SingleContractDocumentType {
        id: SystemDataContract::Dashpay.id(),
        document_type_name: "contactInfo".to_string(),
    });
    let whole_contract = Some(ContractBounds::SingleContract {
        id: SystemDataContract::Dashpay.id(),
    });
    let key_exchange_bounds = Some(ContractBounds::SingleContractDocumentType {
        id: SystemDataContract::KeyExchange.id(),
        document_type_name: "keyExchange".to_string(),
    });
    for key in [
        medium_key(
            4,
            KeyType::ECDSA_SECP256K1,
            Purpose::ENCRYPTION,
            None,
            secp256k1_point(4),
        ),
        medium_key(
            4,
            KeyType::ECDSA_SECP256K1,
            Purpose::ENCRYPTION,
            other_contract,
            secp256k1_point(4),
        ),
        medium_key(
            4,
            KeyType::ECDSA_SECP256K1,
            Purpose::DECRYPTION,
            other_document_type,
            secp256k1_point(4),
        ),
        medium_key(
            4,
            KeyType::ECDSA_SECP256K1,
            Purpose::DECRYPTION,
            whole_contract,
            secp256k1_point(4),
        ),
        medium_key(
            4,
            KeyType::ECDSA_SECP256K1,
            Purpose::AUTHENTICATION,
            contact_request_bounds(),
            secp256k1_point(4),
        ),
        medium_key(
            4,
            KeyType::ML_KEM_768_ECDH_P384,
            Purpose::DECRYPTION,
            key_exchange_bounds,
            Vec::new(),
        ),
    ] {
        assert!(!is_classical_dashpay_key(&key), "{key:?}");
        assert!(
            refuse_classical_dashpay_keys(latest, [&ml_dsa_65_master(), &key]).is_ok(),
            "{key:?}"
        );
    }
    for key in classical_dashpay_pair() {
        assert!(is_classical_dashpay_key(&key), "{key:?}");
    }
}

/// The check every create of the wallet makes before funding applies the rule at the
/// network's version: a post-quantum identity with the pair is refused at the latest, a
/// classical one with the pair passes before key exchanges. The check a claim makes asks for
/// the network's version only when the pair is there, and refuses when it cannot be proved.
#[tokio::test]
async fn should_refuse_the_classical_dashpay_pair_at_the_networks_version() {
    let latest = PlatformVersion::latest().protocol_version;
    let before = before_key_exchanges();
    let [encryption, decryption] = classical_dashpay_pair();
    let post_quantum = [ml_dsa_65_master(), encryption.clone(), decryption.clone()];
    let classical = [secp256k1_master(), encryption, decryption];

    assert_refuses_the_pair(
        refuse_keys_the_network_refuses_now(&sdk_at(latest, Some(latest)), &post_quantum)
            .await
            .map(|_| ()),
        &[4, 5],
        latest,
    );
    assert_eq!(
        refuse_keys_the_network_refuses_now(&sdk_at(latest, Some(before)), &classical)
            .await
            .expect("admitted before key exchanges"),
        before
    );

    assert_refuses_the_pair(
        refuse_classical_dashpay_keys_now(&sdk_at(latest, Some(latest)), &post_quantum).await,
        &[4, 5],
        latest,
    );
    assert!(
        refuse_classical_dashpay_keys_now(&sdk_at(latest, Some(before)), &classical)
            .await
            .is_ok()
    );
    // No version is proved: the keys without the pair pass with no query, the pair does not.
    assert!(
        refuse_classical_dashpay_keys_now(&sdk_at(latest, None), [&ml_dsa_65_master()])
            .await
            .is_ok()
    );
    let refused = refuse_classical_dashpay_keys_now(&sdk_at(latest, None), &post_quantum).await;
    assert!(
        matches!(
            &refused,
            Err(error) if matches!(error.dispatched_source(), PlatformWalletError::Sdk(_))
        ),
        "{refused:?}"
    );
    assert_refused_before_dispatch(refused);
}
