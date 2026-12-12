use super::*;
use crate::PaymentDelivery;
use dash_sdk::platform::identity_keys::{
    derive_identity_key, NEW_IDENTITY_KEYS, NEW_IDENTITY_KEY_TYPE,
};
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::version::PlatformVersion;
use key_wallet::bip32::{ExtendedPrivKey, ExtendedPubKey, KeyDerivationType};

use crate::wallet::identity::network::identity_auth_derivation_path_for_type;

const SEED: [u8; 64] = [0x5A; 64];
const NETWORK: Network = Network::Testnet;
const IDENTITY_INDEX: u32 = 7;

/// The newest protocol version this build knows.
fn latest() -> u32 {
    PlatformVersion::latest().protocol_version
}

/// The protocol version before the first one an identity create carrying the SDK's set is
/// active at, by dpp's activation rule.
fn before_post_quantum_keys() -> u32 {
    let keys: Vec<IdentityPublicKeyInCreation> =
        derive_new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX)
            .unwrap()
            .iter()
            .map(|key| IdentityPublicKeyInCreation::from(&key.public_key))
            .collect();
    let active = IdentityPublicKeyInCreation::identity_create_active_version_range(&keys);
    active.start() - 1
}

/// The key ids of `keys`.
fn key_ids(keys: &[NewIdentityKey]) -> BTreeSet<KeyID> {
    keys.iter().map(|key| key.key.id()).collect()
}

/// A mock SDK that builds at protocol version `sdk_version`, on a network a verified answer
/// showed at `network_version`. An unpinned SDK a verified answer reached builds at least
/// at the network's version; a pin holds it where it is.
fn sdk_at(sdk_version: u32, network_version: u32) -> Sdk {
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_version(PlatformVersion::get(sdk_version).unwrap())
        .build()
        .unwrap();
    sdk.mock_verified_protocol_version(network_version).unwrap();
    sdk
}

fn assert_refused_before_dispatch(error: &PlatformWalletError) {
    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::NotSent,
        "{error:?}"
    );
}

#[test]
fn should_return_the_sdks_post_quantum_keys_where_the_network_admits_them() {
    let keys = new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, latest())
        .unwrap()
        .keys;
    let expected = derive_new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX).unwrap();

    assert_eq!(keys.len(), expected.len());
    assert_eq!(keys.len(), NEW_IDENTITY_KEYS.len());
    for (key, expected) in keys.iter().zip(&expected) {
        assert_eq!(key.key, expected.public_key);
        assert_eq!(key.key.key_type(), NEW_IDENTITY_KEY_TYPE);
        assert_eq!(key.key.key_type(), KeyType::ML_DSA_65);
        assert_eq!(*key.private_key, *expected.private_key);
        assert_eq!(key.private_key.len(), 32);
        let sdk_path = derive_identity_key(
            &SEED,
            NETWORK,
            key.key.key_type(),
            IDENTITY_INDEX,
            key.key.id(),
        )
        .unwrap()
        .path;
        assert_eq!(key.derivation_path.to_string(), sdk_path);
    }
    check_identity_create_keys(latest(), keys.iter().map(|key| &key.key)).unwrap();
}

#[test]
fn should_return_the_classical_set_before_the_network_admits_post_quantum_keys() {
    let before = before_post_quantum_keys();
    let keys = new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, before)
        .unwrap()
        .keys;

    let master = ExtendedPrivKey::new_master(NETWORK, &SEED).unwrap();
    let roles = [
        (Purpose::AUTHENTICATION, SecurityLevel::MASTER),
        (Purpose::AUTHENTICATION, SecurityLevel::CRITICAL),
        (Purpose::AUTHENTICATION, SecurityLevel::HIGH),
        (Purpose::TRANSFER, SecurityLevel::CRITICAL),
    ];
    assert_eq!(keys.len(), roles.len());
    for (key_id, (key, (purpose, security_level))) in (0u32..).zip(keys.iter().zip(roles)) {
        let path = identity_auth_derivation_path_for_type(
            NETWORK,
            KeyDerivationType::ECDSA,
            IDENTITY_INDEX,
            key_id,
        )
        .unwrap();
        let derived = master.derive_priv(&path).unwrap();
        let public_key = ExtendedPubKey::from_priv(&derived)
            .public_key
            .to_compressed();

        assert_eq!(key.key.id(), key_id);
        assert_eq!(key.key.key_type(), KeyType::ECDSA_SECP256K1);
        assert_eq!(key.key.purpose(), purpose);
        assert_eq!(key.key.security_level(), security_level);
        assert_eq!(key.key.data().as_slice(), public_key.as_slice());
        assert_eq!(
            key.private_key.as_slice(),
            &derived.private_key.to_bytes()[..]
        );
        assert_eq!(key.derivation_path, path);
        assert_eq!(
            key.derivation_path.to_string(),
            format!("m/9'/1'/5'/0'/0'/{IDENTITY_INDEX}'/{key_id}'")
        );
        assert!(!key.key.read_only());
        assert!(key.key.contract_bounds().is_none());
    }
    check_identity_create_keys(before, keys.iter().map(|key| &key.key)).unwrap();
}

#[test]
fn should_give_classical_keys_past_the_set_the_high_authentication_role() {
    let keys = classical_new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, 6).unwrap();
    assert_eq!(keys.len(), 6);
    for key in &keys[4..] {
        assert_eq!(key.key.purpose(), Purpose::AUTHENTICATION);
        assert_eq!(key.key.security_level(), SecurityLevel::HIGH);
    }
    assert!(
        classical_new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, 0)
            .expect("no keys")
            .is_empty()
    );
}

#[test]
fn should_refuse_a_key_count_past_the_hardened_range_before_deriving_any_key() {
    for key_count in [u32::MAX, (1 << 31) + 1] {
        let error =
            classical_new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, key_count).unwrap_err();
        std::assert_matches!(&error, PlatformWalletError::InvalidIdentityData(message)
                if message.contains("Invalid key index"));
    }
    assert!(ChildIndex::new((1 << 31) - 1).is_ok());
    assert_eq!(
        classical_new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, 3)
            .expect("keys")
            .len(),
        3
    );
}

#[test]
fn should_refuse_a_network_version_this_build_does_not_know() {
    let error = new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, u32::MAX).unwrap_err();
    std::assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::NetworkProtocolVersionUnsupported { network, .. }
                if *network == u32::MAX);
    assert_refused_before_dispatch(&error);
}

#[test]
fn should_refuse_an_identity_index_the_derivation_refuses() {
    let error = new_identity_keys(&SEED, NETWORK, 1 << 31, latest()).unwrap_err();
    assert_refused_before_dispatch(&error);
}

#[tokio::test]
async fn should_return_the_keys_of_the_version_the_network_proves() {
    let sdk = sdk_at(latest(), latest());
    let keys = new_identity_keys_now(&sdk, &SEED, NETWORK, IDENTITY_INDEX)
        .await
        .unwrap()
        .keys;
    assert_eq!(keys.len(), NEW_IDENTITY_KEYS.len());
    assert!(keys
        .iter()
        .all(|key| key.key.key_type() == KeyType::ML_DSA_65));

    let sdk = sdk_at(latest(), before_post_quantum_keys());
    let keys = new_identity_keys_now(&sdk, &SEED, NETWORK, IDENTITY_INDEX)
        .await
        .unwrap()
        .keys;
    assert_eq!(keys.len(), CLASSICAL_NEW_IDENTITY_KEY_COUNT as usize);
    assert!(keys
        .iter()
        .all(|key| key.key.key_type() == KeyType::ECDSA_SECP256K1));
}

#[tokio::test]
async fn should_refuse_when_the_networks_version_cannot_be_proved() {
    let sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
    let error = new_identity_keys_now(&sdk, &SEED, NETWORK, IDENTITY_INDEX)
        .await
        .unwrap_err();
    std::assert_matches!(error.dispatched_source(), PlatformWalletError::Sdk(_));
    assert_refused_before_dispatch(&error);
}

#[test]
fn should_verify_the_post_quantum_keys_against_the_seed_that_derived_them() {
    let keys = new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, latest())
        .unwrap()
        .keys;
    let verified = seed_verified_key_ids(
        &SEED,
        NETWORK,
        IDENTITY_INDEX,
        keys.iter().map(|key| &key.key),
        "test",
    );
    assert_eq!(verified, key_ids(&keys));

    let other_seed = [0x11; 64];
    assert!(seed_verified_key_ids(
        &other_seed,
        NETWORK,
        IDENTITY_INDEX,
        keys.iter().map(|key| &key.key),
        "test",
    )
    .is_empty());
    assert!(seed_verified_key_ids(
        &SEED,
        NETWORK,
        IDENTITY_INDEX + 1,
        keys.iter().map(|key| &key.key),
        "test",
    )
    .is_empty());

    let classical = new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, before_post_quantum_keys())
        .unwrap()
        .keys;
    assert!(seed_verified_key_ids(
        &SEED,
        NETWORK,
        IDENTITY_INDEX,
        classical.iter().map(|key| &key.key),
        "test",
    )
    .is_empty());
}

#[tokio::test]
async fn should_ask_for_the_seed_only_when_a_key_needs_the_check() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use crate::wallet::identity::network::signing_key::tests::wallet_with_signing_keys_on;
    use crate::wallet::persister::NoPlatformPersistence;

    // The seed of the wallet `wallet_with_signing_keys_on` creates.
    const WALLET_SEED: [u8; 64] = [7; 64];
    let wallet = wallet_with_signing_keys_on(
        dash_sdk::SdkBuilder::new_mock().build().unwrap(),
        Arc::new(NoPlatformPersistence),
    )
    .await;
    let wallet = wallet.identity();
    let network = wallet.core.sdk.network;

    let asked = AtomicUsize::new(0);
    let resolve = || -> Result<Zeroizing<[u8; 64]>, PlatformWalletError> {
        asked.fetch_add(1, Ordering::SeqCst);
        Ok(Zeroizing::new(WALLET_SEED))
    };
    let classical = new_identity_keys(
        &WALLET_SEED,
        network,
        IDENTITY_INDEX,
        before_post_quantum_keys(),
    )
    .unwrap()
    .keys;
    assert!(wallet
        .seed_verified_key_ids_from(
            Some(&resolve),
            IDENTITY_INDEX,
            classical.iter().map(|key| &key.key),
            "test",
        )
        .await
        .is_empty());
    assert_eq!(asked.load(Ordering::SeqCst), 0);

    let post_quantum = new_identity_keys(&WALLET_SEED, network, IDENTITY_INDEX, latest())
        .unwrap()
        .keys;
    assert_eq!(
        wallet
            .seed_verified_key_ids_from(
                Some(&resolve),
                IDENTITY_INDEX,
                post_quantum.iter().map(|key| &key.key),
                "test",
            )
            .await,
        key_ids(&post_quantum)
    );
    assert_eq!(asked.load(Ordering::SeqCst), 1);

    let unreadable = || -> Result<Zeroizing<[u8; 64]>, PlatformWalletError> {
        Err(PlatformWalletError::KeyDerivation("locked".to_string()))
    };
    assert!(wallet
        .seed_verified_key_ids_from(
            Some(&unreadable),
            IDENTITY_INDEX,
            post_quantum.iter().map(|key| &key.key),
            "test",
        )
        .await
        .is_empty());
    assert!(wallet
        .seed_verified_key_ids_from(
            None,
            IDENTITY_INDEX,
            post_quantum.iter().map(|key| &key.key),
            "test",
        )
        .await
        .is_empty());

    // Keys another wallet's seed derived, checked against that very seed.
    let foreign = new_identity_keys(&SEED, network, IDENTITY_INDEX, latest())
        .unwrap()
        .keys;
    let foreign_seed =
        || -> Result<Zeroizing<[u8; 64]>, PlatformWalletError> { Ok(Zeroizing::new(SEED)) };
    assert!(wallet
        .seed_verified_key_ids_from(
            Some(&foreign_seed),
            IDENTITY_INDEX,
            foreign.iter().map(|key| &key.key),
            "test",
        )
        .await
        .is_empty());
}

#[test]
fn should_give_the_keys_the_funding_minimum_the_estimate_gives_them() {
    for version in [latest(), before_post_quantum_keys()] {
        let platform_version = PlatformVersion::get(version).unwrap();
        let keys = new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, version).unwrap();
        assert_eq!(keys.network_version, version);
        let public_keys: Vec<IdentityPublicKey> =
            keys.keys.iter().map(|key| key.key.clone()).collect();
        assert_eq!(
            keys.funding_minimum_credits,
            IdentityCreateTransition::estimated_funding_for_keys(&public_keys, 0, platform_version)
                .expect("an estimate")
        );
        assert!(
            keys.funding_minimum_credits
                >= IdentityCreateTransition::estimated_fee_for_keys(
                    &public_keys,
                    0,
                    platform_version
                )
                .expect("an estimate")
        );
    }
}

#[test]
fn should_give_the_funding_minimum_without_a_seed_with_and_without_the_dashpay_pair() {
    for version in [latest(), before_post_quantum_keys()] {
        let platform_version = PlatformVersion::get(version).unwrap();
        let keys = new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, version).unwrap();
        assert_eq!(
            new_identity_funding_minimum(NETWORK, false, version).expect("a minimum"),
            keys.funding_minimum_credits
        );

        let bounds = ContractBounds::SingleContractDocumentType {
            id: SystemDataContract::Dashpay.id(),
            document_type_name: "contactRequest".to_string(),
        };
        let first_dashpay_key_id = keys.keys.len() as KeyID;
        let mut with_pair: Vec<IdentityPublicKey> =
            keys.keys.iter().map(|key| key.key.clone()).collect();
        for (key_id, purpose) in
            (first_dashpay_key_id..).zip([Purpose::ENCRYPTION, Purpose::DECRYPTION])
        {
            with_pair.push(
                IdentityPublicKeyV0 {
                    id: key_id,
                    purpose,
                    security_level: SecurityLevel::MEDIUM,
                    contract_bounds: Some(bounds.clone()),
                    key_type: KeyType::ECDSA_SECP256K1,
                    read_only: false,
                    data: vec![2; 33].into(),
                    disabled_at: None,
                }
                .into(),
            );
        }
        let with_dashpay = new_identity_funding_minimum(NETWORK, true, version).unwrap();
        assert_eq!(
            with_dashpay,
            IdentityCreateTransition::estimated_funding_for_keys(&with_pair, 0, platform_version)
                .expect("an estimate")
        );
        assert!(with_dashpay > keys.funding_minimum_credits);
    }
}

#[tokio::test]
async fn should_refuse_keys_an_sdk_pinned_below_their_version_cannot_build() {
    let pinned = before_post_quantum_keys();
    let sdk = sdk_at(pinned, latest());
    let error = new_identity_keys_now(&sdk, &SEED, NETWORK, IDENTITY_INDEX)
        .await
        .unwrap_err();
    std::assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::IdentityKeysNeedNewerSdkVersion {
                sdk_version,
                network_version,
                active_from,
            } if *sdk_version == pinned
                && *network_version == latest()
                && *active_from == pinned + 1);
    assert_refused_before_dispatch(&error);

    let error = new_identity_funding_minimum_now(&sdk, NETWORK, true)
        .await
        .unwrap_err();
    std::assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::IdentityKeysNeedNewerSdkVersion { .. }
    );
}

/// A wallet on an SDK at the latest version, whose network a verified answer showed there.
async fn wallet_at_the_latest_version() -> (
    std::sync::Arc<crate::PlatformWalletManager<crate::test_support::NoopTestPersister>>,
    std::sync::Arc<crate::wallet::PlatformWallet>,
) {
    let (manager, wallet_id) = crate::test_support::test_platform_wallet_manager_on(
        sdk_at(latest(), latest()),
        std::sync::Arc::new(crate::test_support::NoopTestPersister),
    )
    .await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    (manager, wallet)
}

#[tokio::test]
async fn should_refuse_to_derive_the_keys_of_a_wallet_from_another_wallets_seed() {
    let (_manager, wallet) = wallet_at_the_latest_version().await;
    let error = wallet
        .identity()
        .new_identity_keys_now(&[0x11; 64], 0)
        .await
        .unwrap_err();
    std::assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::SeedMismatch { .. }
    );
    assert_refused_before_dispatch(&error);

    let seed =
        crate::seed_for_mnemonic(crate::test_support::TEST_PLATFORM_WALLET_MNEMONIC).unwrap();
    let keys = wallet
        .identity()
        .new_identity_keys_now(&seed, 0)
        .await
        .unwrap();
    assert_eq!(keys.keys.len(), NEW_IDENTITY_KEYS.len());
}

#[tokio::test]
async fn should_hand_the_keys_to_the_store_only_while_the_wallet_is_the_managers() {
    let seed =
        crate::seed_for_mnemonic(crate::test_support::TEST_PLATFORM_WALLET_MNEMONIC).unwrap();

    let (_manager, wallet) = wallet_at_the_latest_version().await;
    let keys = wallet
        .identity()
        .new_identity_keys_now(&seed, 0)
        .await
        .unwrap();
    let expected: Vec<(KeyID, DerivationPath)> = keys
        .keys
        .iter()
        .map(|key| (key.key.id(), key.derivation_path.clone()))
        .collect();
    let mut stored = Vec::new();
    let persisted = wallet
        .identity()
        .persist_new_identity_keys(keys.keys, |key| {
            stored.push(key.key.id());
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(
        stored,
        expected.iter().map(|(id, _)| *id).collect::<Vec<_>>()
    );
    assert_eq!(
        persisted
            .iter()
            .map(|key| (key.key.id(), key.derivation_path.clone()))
            .collect::<Vec<_>>(),
        expected
    );

    // Removed after the keys were derived.
    let (manager, wallet) = wallet_at_the_latest_version().await;
    let identity = wallet.identity().clone();
    let keys = identity.new_identity_keys_now(&seed, 0).await.unwrap();
    manager.remove_wallet(&wallet.wallet_id()).await.unwrap();
    let mut calls = 0;
    let error = identity
        .persist_new_identity_keys(keys.keys, |_| {
            calls += 1;
            Ok(())
        })
        .await
        .unwrap_err();
    std::assert_matches!(error, PlatformWalletError::WalletRemovedBeforeKeysStored(_));
    assert_refused_before_dispatch(&error);
    assert_eq!(calls, 0);

    // Re-created under its id after the keys were derived.
    let (manager, wallet) = wallet_at_the_latest_version().await;
    let identity = wallet.identity().clone();
    let keys = identity.new_identity_keys_now(&seed, 0).await.unwrap();
    manager.remove_wallet(&wallet.wallet_id()).await.unwrap();
    manager
        .create_wallet_from_seed_bytes(
            NETWORK,
            &seed,
            key_wallet::wallet::initialization::WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .unwrap();
    let mut calls = 0;
    let error = identity
        .persist_new_identity_keys(keys.keys, |_| {
            calls += 1;
            Ok(())
        })
        .await
        .unwrap_err();
    std::assert_matches!(error, PlatformWalletError::WalletRemovedBeforeKeysStored(_));
    assert_eq!(calls, 0);
    assert!(identity.refuse_if_wallet_replaced().await.is_err());
}

#[tokio::test]
async fn should_stop_at_the_first_key_the_store_refuses() {
    let seed =
        crate::seed_for_mnemonic(crate::test_support::TEST_PLATFORM_WALLET_MNEMONIC).unwrap();
    let (_manager, wallet) = wallet_at_the_latest_version().await;
    let keys = wallet
        .identity()
        .new_identity_keys_now(&seed, 0)
        .await
        .unwrap();
    let mut calls = 0;
    let error = wallet
        .identity()
        .persist_new_identity_keys(keys.keys, |_| {
            calls += 1;
            Err(PlatformWalletError::Persistence("refused".to_string()))
        })
        .await
        .unwrap_err();
    std::assert_matches!(error, PlatformWalletError::Persistence(_));
    assert_eq!(calls, 1);
}
