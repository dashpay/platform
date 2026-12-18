use super::*;
use crate::wallet::identity::network::identity_handle::derive_ecdsa_identity_auth_keypair_from_master;
use crate::wallet::identity::network::new_identity_takes_classical_dashpay_keys;
use crate::{error::PaymentDelivery, test_support::prelude::*};
use dpp::identity::identity_public_key::v1::IdentityPublicKeyV1;
use dpp::util::{ecdsa_p384, ml_dsa_65};
use std::sync::atomic::{AtomicUsize, Ordering};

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

fn assert_refused_before_dispatch<T: std::fmt::Debug>(result: WalletResult<T>) {
    let error = result.unwrap_err();
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
}

#[test]
fn should_refuse_a_secp256k1_master_key_only_from_protocol_version_16() {
    let secp256k1 = keys(&[&secp256k1_master()]);
    assert!(refuse_keys_the_network_refuses(&secp256k1, 15, 15).is_ok());
    let refused = refuse_keys_the_network_refuses(&secp256k1, 16, 16);
    assert_matches!(&refused, Err(error) if error.to_string().contains("protocol version 16"));
    assert_refused_before_dispatch(refused);

    assert!(refuse_keys_the_network_refuses(&keys(&[&ml_dsa_65_master()]), 16, 16).is_ok());
}

#[test]
fn should_refuse_a_key_type_that_does_not_exist_yet_at_the_networks_version() {
    let p384 = key(
        1,
        KeyType::ECDSA_P384,
        SecurityLevel::MEDIUM,
        ecdsa_p384::public_key_from_private_key(&[3; 48]).unwrap(),
    );
    let refused = refuse_keys_the_network_refuses(&keys(&[&secp256k1_master(), &p384]), 15, 15);
    assert_matches!(&refused, Err(error) if error.to_string().contains("active from protocol version 16"));
    assert_refused_before_dispatch(refused);
}

#[test]
fn should_refuse_a_network_version_this_build_does_not_know() {
    let refused =
        refuse_keys_the_network_refuses(&keys(&[&secp256k1_master()]), u32::MAX, u32::MAX);
    assert_matches!(
        refused,
        Err(PlatformWalletError::NetworkProtocolVersionUnsupported { .. })
    );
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

#[test]
fn should_refuse_keys_the_sdks_version_cannot_carry() {
    let refused = refuse_keys_the_sdk_cannot_build(15, 16, [&ml_dsa_65_master()]);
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
    assert!(refuse_keys_the_sdk_cannot_build(16, 16, [&ml_dsa_65_master()]).is_ok());
    assert!(refuse_keys_the_sdk_cannot_build(15, 15, [&secp256k1_master()]).is_ok());

    let refused = refuse_keys_the_network_refuses(&keys(&[&ml_dsa_65_master()]), 16, 15);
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
    let check = |sdk: Sdk, key: IdentityPublicKey| async move {
        refuse_new_identity_keys(&sdk, &keys(&[&key]), &master_only()).await
    };
    assert_eq!(
        check(sdk_at(latest, Some(latest)), ml_dsa_65_master())
            .await
            .unwrap(),
        latest
    );

    assert_eq!(
        check(sdk_at(latest, Some(15)), secp256k1_master())
            .await
            .unwrap(),
        15
    );
    let refused = check(sdk_at(latest, Some(15)), ml_dsa_65_master()).await;
    assert_matches!(&refused, Err(error) if error.to_string().contains("protocol version 16"));
    assert_refused_before_dispatch(refused);

    let refused = check(sdk_at(15, Some(latest)), ml_dsa_65_master()).await;
    assert_matches!(
    &refused,
    Err(error) if matches!(
        error.dispatched_source(),
        PlatformWalletError::IdentityKeysNeedNewerSdkVersion { sdk_version: 15, .. }
    ));
    assert_refused_before_dispatch(refused);

    let refused = check(sdk_at(latest, None), ml_dsa_65_master()).await;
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
/// classical one with the pair passes before key exchanges. The check a claim makes does the
/// same at the version it is given, and refuses when that cannot be proved.
#[tokio::test]
async fn should_refuse_the_classical_dashpay_pair_at_the_networks_version() {
    let latest = PlatformVersion::latest().protocol_version;
    let before = before_key_exchanges();
    let [encryption, decryption] = classical_dashpay_pair();
    let post_quantum = [ml_dsa_65_master(), encryption.clone(), decryption.clone()];
    let classical = [secp256k1_master(), encryption, decryption];

    assert_refuses_the_pair(
        refuse_new_identity_keys(
            &sdk_at(latest, Some(latest)),
            &keys(&post_quantum.iter().collect::<Vec<_>>()),
            &master_only(),
        )
        .await
        .map(|_| ()),
        &[4, 5],
        latest,
    );
    assert_eq!(
        refuse_new_identity_keys(
            &sdk_at(latest, Some(before)),
            &keys(&classical.iter().collect::<Vec<_>>()),
            &master_only(),
        )
        .await
        .expect("admitted before key exchanges"),
        before
    );

    let claim = |keys: &[IdentityPublicKey], version: Result<u32, dash_sdk::Error>| {
        let keys = self::keys(&keys.iter().collect::<Vec<_>>());
        async move {
            refuse_claimed_identity_keys(&sdk_at(latest, None), &keys, &master_only(), async {
                version
            })
            .await
        }
    };
    assert_refuses_the_pair(
        claim(&post_quantum, Ok(latest)).await.map(|_| ()),
        &[4, 5],
        latest,
    );
    assert_eq!(
        claim(&classical, Ok(before)).await.expect("admitted"),
        before
    );
    let refused = claim(
        &post_quantum,
        Err(dash_sdk::Error::Config("no answer".to_string())),
    )
    .await;
    assert!(
        matches!(
            &refused,
            Err(error) if matches!(error.dispatched_source(), PlatformWalletError::Sdk(_))
        ),
        "{refused:?}"
    );
    assert_refused_before_dispatch(refused);
}

/// A claim proves the network's version once, with the pair or without it, and checks the pair
/// before the rest: here before the policy, which refuses a MASTER key alone.
#[tokio::test]
async fn should_check_a_claims_keys_at_one_proved_version_the_pair_first() {
    let latest = PlatformVersion::latest().protocol_version;
    let before = before_key_exchanges();
    let [encryption, decryption] = classical_dashpay_pair();
    // The SDK proves no version: a second probe through it would fail the claim.
    let sdk = sdk_at(latest, None);
    let probes = AtomicUsize::new(0);
    let probe = |version: u32| {
        let probes = &probes;
        async move {
            probes.fetch_add(1, Ordering::Relaxed);
            Ok(version)
        }
    };

    let with_the_pair = keys(&[&secp256k1_master(), &encryption, &decryption]);
    for keys in [with_the_pair, keys(&[&secp256k1_master()])] {
        let admitted =
            refuse_claimed_identity_keys(&sdk, &keys, &master_only(), probe(before)).await;
        assert_eq!(admitted.expect("admitted"), before);
    }
    let refused = refuse_claimed_identity_keys(
        &sdk,
        &keys(&[&ml_dsa_65_master(), &encryption, &decryption]),
        &CreationKeyPolicy::default(),
        probe(latest),
    )
    .await;
    assert_refuses_the_pair(refused.map(|_| ()), &[4, 5], latest);
    assert_eq!(probes.load(Ordering::Relaxed), 3);
}

/// An SDK pinned below the version the keys need refuses the classical DashPay pair first,
/// naming its keys, where the network has key exchanges; keys without the pair get the pin's
/// refusal.
#[tokio::test]
async fn should_refuse_the_classical_dashpay_pair_before_the_sdks_pin() {
    let latest = PlatformVersion::latest().protocol_version;
    let [encryption, decryption] = classical_dashpay_pair();
    let pinned = sdk_at(15, Some(latest));

    assert_refuses_the_pair(
        refuse_new_identity_keys(
            &pinned,
            &keys(&[&ml_dsa_65_master(), &encryption, &decryption]),
            &master_only(),
        )
        .await
        .map(|_| ()),
        &[4, 5],
        latest,
    );
    let refused =
        refuse_new_identity_keys(&pinned, &keys(&[&ml_dsa_65_master()]), &master_only()).await;
    assert_matches!(
    &refused,
    Err(error) if matches!(
        error.dispatched_source(),
        PlatformWalletError::IdentityKeysNeedNewerSdkVersion {
            sdk_version: 15,
            network_version,
            active_from: 16,
        } if *network_version == latest
    ));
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
