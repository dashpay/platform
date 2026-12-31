use super::*;
use crate::wallet::identity::network::identity_handle::derive_ecdsa_identity_auth_keypair_from_master;
use crate::wallet::identity::network::new_identity_takes_classical_dashpay_keys;
use crate::{error::PaymentDelivery, test_support::prelude::*};
use dpp::util::{ecdsa_p384, slh_dsa_sha2_128s};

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

fn assert_refused_before_dispatch(result: WalletResult<()>) {
    let error = result.unwrap_err();
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
}

/// The network still takes a secp256k1 master key at protocol version 16. A master key of
/// another classical type, here ECDSA_HASH160, is refused from 16.
#[test]
fn should_take_a_secp256k1_master_key_and_refuse_a_hash160_one_from_protocol_version_16() {
    let secp256k1 = secp256k1_master();
    assert!(refuse_keys_the_network_refuses(15, [&secp256k1]).is_ok());
    assert!(refuse_keys_the_network_refuses(16, [&secp256k1]).is_ok());

    let hash160 = key(
        0,
        KeyType::ECDSA_HASH160,
        SecurityLevel::MASTER,
        vec![2; 20],
    );
    assert!(refuse_keys_the_network_refuses(15, [&hash160]).is_ok());
    let refused = refuse_keys_the_network_refuses(16, [&hash160]);
    assert_matches!(&refused, Err(error) if error.to_string().contains("protocol version 16"));
    assert_refused_before_dispatch(refused);

    assert!(refuse_keys_the_network_refuses(16, [&post_quantum_master()]).is_ok());
}

#[test]
fn should_refuse_a_key_type_that_does_not_exist_yet_at_the_networks_version() {
    let p384 = key(
        1,
        KeyType::ECDSA_P384,
        SecurityLevel::MEDIUM,
        ecdsa_p384::public_key_from_private_key(&[3; 48]).unwrap(),
    );
    let secp256k1 = secp256k1_master();
    let refused = refuse_keys_the_network_refuses(15, [&secp256k1, &p384]);
    assert_matches!(&refused, Err(error) if error.to_string().contains("active from protocol version 16"));
    assert_refused_before_dispatch(refused);
}

#[test]
fn should_name_each_refusal_of_a_new_identitys_keys_by_its_own_error() {
    use dpp::consensus::basic::UnsupportedProtocolVersionError;

    let refusal = |error| identity_create_keys_refusal(error);

    let not_active = refusal(IdentityCreateKeysError::NotActive {
        active_from: 16,
        network: 15,
    });
    assert_matches!(
        not_active.dispatched_source(),
        PlatformWalletError::NewIdentityKeysRefused(message) if message.contains("active from")
    );
    let refused = refusal(IdentityCreateKeysError::Refused {
        network: 16,
        error: Box::new(UnsupportedProtocolVersionError::new(1, 16).into()),
    });
    assert_matches!(
        refused.dispatched_source(),
        PlatformWalletError::NewIdentityKeysRefused(message) if message.contains("would refuse")
    );
    let disabled = refusal(IdentityCreateKeysError::DisabledKey { key_id: 1 });
    assert_matches!(
        disabled.dispatched_source(),
        PlatformWalletError::NewIdentityKeysRefused(message) if message.contains("key 1 is disabled")
    );
    // A check that failed is no verdict on the keys.
    let failed = refusal(IdentityCreateKeysError::Check(Box::new(
        dpp::ProtocolError::Generic("tables".into()),
    )));
    assert_matches!(
        failed.dispatched_source(),
        PlatformWalletError::InvalidIdentityData(message) if message.contains("could not check")
    );
    let unknown = refusal(IdentityCreateKeysError::UnknownProtocolVersion {
        network: 99,
        latest_supported: 16,
    });
    assert_matches!(
        unknown.dispatched_source(),
        PlatformWalletError::NetworkProtocolVersionUnsupported { network: 99, .. }
    );
    let unproved = refusal(IdentityCreateKeysError::NetworkVersion(Box::new(
        dash_sdk::Error::Generic("offline".into()),
    )));
    assert_matches!(unproved.dispatched_source(), PlatformWalletError::Sdk(_));
    for error in [not_active, refused, disabled, failed, unknown, unproved] {
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    }
}

#[test]
fn should_refuse_a_network_version_this_build_does_not_know() {
    let refused = refuse_keys_the_network_refuses(u32::MAX, [&secp256k1_master()]);
    assert_matches!(
        refused,
        Err(PlatformWalletError::NetworkProtocolVersionUnsupported { .. })
    );
}

fn post_quantum_master() -> IdentityPublicKey {
    key(
        0,
        KeyType::SLH_DSA_SHA2_128S,
        SecurityLevel::MASTER,
        slh_dsa_sha2_128s::public_key_from_seed(&[3; 32]),
    )
}

#[test]
fn should_refuse_keys_the_sdks_version_cannot_carry() {
    let refused = refuse_keys_the_sdk_cannot_build(15, 16, [&post_quantum_master()]);
    assert_matches!(
    &refused,
    Err(error) if matches!(
        error.dispatched_source(),
        PlatformWalletError::IdentityKeysNeedNewerSdkVersion {
            sdk_version: 15,
            network_version: 16,
            active_from: 16,
        }
    ));
    assert_refused_before_dispatch(refused);
    assert!(refuse_keys_the_sdk_cannot_build(16, 16, [&post_quantum_master()]).is_ok());
    assert!(refuse_keys_the_sdk_cannot_build(15, 15, [&secp256k1_master()]).is_ok());
}

fn sdk_at(sdk_version: u32, network_version: Option<u32>) -> Sdk {
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_version(PlatformVersion::get(sdk_version).unwrap())
        .build()
        .unwrap();
    if let Some(network_version) = network_version {
        sdk.mock_verified_protocol_version(network_version).unwrap();
    }
    sdk
}

#[tokio::test]
async fn should_check_the_keys_at_the_networks_version_and_at_the_sdks() {
    let latest = PlatformVersion::latest().protocol_version;
    assert_eq!(
        refuse_keys_the_network_refuses_now(
            &sdk_at(latest, Some(latest)),
            [&post_quantum_master()]
        )
        .await
        .unwrap(),
        latest
    );

    assert_eq!(
        refuse_keys_the_network_refuses_now(&sdk_at(latest, Some(15)), [&secp256k1_master()])
            .await
            .unwrap(),
        15
    );
    let refused =
        refuse_keys_the_network_refuses_now(&sdk_at(latest, Some(15)), [&post_quantum_master()])
            .await
            .map(|_| ());
    assert_matches!(&refused, Err(error) if error.to_string().contains("protocol version 16"));
    assert_refused_before_dispatch(refused);

    let refused =
        refuse_keys_the_network_refuses_now(&sdk_at(15, Some(latest)), [&post_quantum_master()])
            .await
            .map(|_| ());
    assert_matches!(
    &refused,
    Err(error) if matches!(
        error.dispatched_source(),
        PlatformWalletError::IdentityKeysNeedNewerSdkVersion { sdk_version: 15, .. }
    ));
    assert_refused_before_dispatch(refused);

    let refused =
        refuse_keys_the_network_refuses_now(&sdk_at(latest, None), [&post_quantum_master()])
            .await
            .map(|_| ());
    assert_matches!(
            &refused,
            Err(error) if matches!(error.dispatched_source(), PlatformWalletError::Sdk(_)));
    assert_refused_before_dispatch(refused);
}

/// A secp256k1 public key the wallet derives, at identity key `index` of a fixed seed.
fn secp256k1_point(index: u32) -> Vec<u8> {
    let master =
        key_wallet::bip32::ExtendedPrivKey::new_master(key_wallet::Network::Testnet, &[7; 64])
            .expect("a master key");
    derive_ecdsa_identity_auth_keypair_from_master(&master, key_wallet::Network::Testnet, 0, index)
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
    let keys = [
        post_quantum_master(),
        encryption.clone(),
        decryption.clone(),
    ];

    let refused = refuse_classical_dashpay_keys(latest, &keys);
    assert!(
        matches!(&refused, Err(error) if error.to_string().contains("register the identity without them")),
        "{refused:?}"
    );
    assert_refuses_the_pair(refused, &[4, 5], latest);
    // One key of the pair is refused as well.
    assert_refuses_the_pair(
        refuse_classical_dashpay_keys(latest, [&post_quantum_master(), &decryption]),
        &[5],
        latest,
    );

    let before = before_key_exchanges();
    assert!(refuse_classical_dashpay_keys(before, &keys).is_ok());
    assert!(refuse_classical_dashpay_keys(latest, [&post_quantum_master()]).is_ok());
}

/// The answer a host asks before adding the pair ([`new_identity_takes_classical_dashpay_keys`])
/// and the refusal of the pair apply one rule: the pair is refused exactly where a new identity
/// does not take it.
#[test]
fn should_refuse_the_classical_dashpay_pair_exactly_where_a_new_identity_does_not_take_it() {
    let [encryption, decryption] = classical_dashpay_pair();
    let keys = [post_quantum_master(), encryption, decryption];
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
            refuse_classical_dashpay_keys(latest, [&post_quantum_master(), &key]).is_ok(),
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
    let post_quantum = [
        post_quantum_master(),
        encryption.clone(),
        decryption.clone(),
    ];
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
    // A classical key set that crosses the activation: its secp256k1 master key is still
    // taken at the latest version, so it is refused for the pair, as a post-quantum one is.
    assert_refuses_the_pair(
        refuse_keys_the_network_refuses_now(&sdk_at(latest, Some(latest)), &classical)
            .await
            .map(|_| ()),
        &[4, 5],
        latest,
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
        refuse_classical_dashpay_keys_now(&sdk_at(latest, None), [&post_quantum_master()])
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

#[tokio::test]
async fn should_check_temporary_bounds_before_funding_registration() {
    let version = PlatformVersion::latest();
    let sdk = sdk_at(version.protocol_version, Some(version.protocol_version));
    let now = 1_800_000_000_000;
    let latest = now
        + version
            .system_limits
            .max_temporary_classical_key_lifetime_ms
            .unwrap();
    sdk.mock_verified_block_time(now).unwrap();
    let master = post_quantum_master();
    // An ECDSA_P384 key above MEDIUM may be registered only with an expiry: a temporary key.
    let session = key(
        1,
        KeyType::ECDSA_P384,
        SecurityLevel::HIGH,
        ecdsa_p384::public_key_from_private_key(&[1; 48]).unwrap(),
    );
    let valid = session.clone().with_limits(Some(100), Some(latest));
    refuse_keys_the_network_refuses_now(&sdk, [&master, &valid])
        .await
        .unwrap();
    let refusal = |reason: &str| {
        format!(
            "Platform at protocol version {} would refuse these identity keys: key 1 {reason}",
            version.protocol_version
        )
    };
    for (expiry, date) in [
        (now, "2027-01-15 08:00:00"),
        (now - 1, "2027-01-15 07:59:59"),
    ] {
        let expired = session.clone().with_limits(Some(100), Some(expiry));
        let error = refuse_keys_the_network_refuses_now(&sdk, [&master, &expired])
            .await
            .unwrap_err();
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
        assert_matches!(error.dispatched_source(), PlatformWalletError::NewIdentityKeysRefused(message)
        if *message == refusal(&format!(
            "expires at {date} UTC, which is not later than 2027-01-15 08:00:00 UTC, the time \
             of the last proved block"
        )));
    }
    let most = version
        .system_limits
        .max_temporary_classical_key_budget
        .unwrap();
    for (budget, carried) in [
        (Some(most + 1), "not 10.00000000001 DASH"),
        (None, "and it has none"),
    ] {
        let unbounded = session.clone().with_limits(budget, Some(latest));
        let error = refuse_keys_the_network_refuses_now(&sdk, [&master, &unbounded])
            .await
            .unwrap_err();
        assert_matches!(error.dispatched_source(), PlatformWalletError::NewIdentityKeysRefused(message)
        if *message == refusal(&format!(
            "is a temporary key and must carry a total budget of at most 10 DASH, {carried}"
        )));
    }
    let late = session.with_limits(Some(100), Some(latest + 1));
    let error = refuse_keys_the_network_refuses_now(&sdk, [&master, &late])
        .await
        .unwrap_err();
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_matches!(error.dispatched_source(), PlatformWalletError::NewIdentityKeysRefused(message)
    if *message == refusal(
        "is a temporary key and must expire at 2027-01-29 08:00:00.000 UTC at the latest, not \
         2027-01-29 08:00:00.001 UTC"
    ));
    // A secp256k1 key is no temporary key: neither bound holds it, before protocol version 16
    // or from it.
    let secp256k1 = key(
        1,
        KeyType::ECDSA_SECP256K1,
        SecurityLevel::HIGH,
        secp256k1_point(1),
    )
    .with_limits(None, Some(latest + 1));
    refuse_keys_the_network_refuses_now(&sdk_at(15, Some(15)), [&secp256k1_master(), &secp256k1])
        .await
        .unwrap();
    refuse_keys_the_network_refuses_now(&sdk, [&master, &secp256k1])
        .await
        .unwrap();
}
