use super::*;
use crate::PaymentDelivery;
use dash_sdk::platform::identity_keys::{derive_identity_key, NEW_IDENTITY_KEYS};
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::version::PlatformVersion;
use key_wallet::bip32::{ExtendedPrivKey, ExtendedPubKey, KeyDerivationType};
use std::assert_matches;

use crate::wallet::identity::network::identity_auth_derivation_path_for_type;
use crate::wallet::identity::network::key_admission::refuse_classical_dashpay_keys;

/// The keys for key exchanges take the ids after the identity's highest where the wallet can
/// derive a key there, and otherwise the lowest ids below 2^31 the identity does not hold.
#[test]
fn should_take_a_key_exchange_key_id_the_wallet_can_derive() {
    let key_exchange_key_id =
        |identity: &Identity| key_exchange_key_ids(identity, 1).map(|ids| ids[0]);
    use dpp::identity::v0::IdentityV0;
    let with_ids = |ids: &[KeyID]| {
        Identity::V0(IdentityV0 {
            id: Identifier::new([7; 32]),
            public_keys: ids
                .iter()
                .map(|&id| {
                    (
                        id,
                        IdentityPublicKeyV0 {
                            id,
                            purpose: Purpose::AUTHENTICATION,
                            security_level: SecurityLevel::HIGH,
                            contract_bounds: None,
                            key_type: KeyType::ECDSA_SECP256K1,
                            read_only: false,
                            data: vec![2; 33].into(),
                            disabled_at: None,
                        }
                        .into(),
                    )
                })
                .collect(),
            balance: 0,
            revision: 0,
        })
    };
    assert_eq!(key_exchange_key_id(&with_ids(&[])), Some(0));
    assert_eq!(key_exchange_key_id(&with_ids(&[0, 1, 2, 3])), Some(4));
    assert_eq!(key_exchange_key_id(&with_ids(&[0, 5])), Some(6));
    // 2^31 is past the hardened range: the lowest free id below it
    assert_eq!(
        key_exchange_key_id(&with_ids(&[0, 1, DERIVABLE_KEY_IDS - 1])),
        Some(2)
    );
    assert_eq!(key_exchange_key_id(&with_ids(&[0, KeyID::MAX])), Some(1));
    // Two keys: the next two ids, or the lowest two free ones.
    assert_eq!(
        key_exchange_key_ids(&with_ids(&[0, 1, 2, 3]), 2),
        Some(vec![4, 5])
    );
    assert_eq!(
        key_exchange_key_ids(&with_ids(&[0, 2, DERIVABLE_KEY_IDS - 1]), 2),
        Some(vec![1, 3])
    );
    assert!(
        identity_key_derivation_path(
            Network::Testnet,
            KeyType::ML_KEM_768_ECDH_P384,
            0,
            DERIVABLE_KEY_IDS - 1
        )
        .is_ok()
            && identity_key_derivation_path(
                Network::Testnet,
                KeyType::ML_KEM_768_ECDH_P384,
                0,
                DERIVABLE_KEY_IDS
            )
            .is_err(),
        "the bound is the derivation's"
    );
}

const SEED: [u8; 64] = [0x5A; 64];
const NETWORK: Network = Network::Testnet;
const IDENTITY_INDEX: u32 = 7;

fn latest() -> u32 {
    PlatformVersion::latest().protocol_version
}

fn before_post_quantum_keys() -> u32 {
    let keys: Vec<IdentityPublicKeyInCreation> =
        derive_new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, PlatformVersion::latest())
            .expect("the SDK's keys")
            .iter()
            .map(|key| IdentityPublicKeyInCreation::from(&key.public_key))
            .collect();
    let active = IdentityPublicKeyInCreation::identity_create_active_version_range(&keys);
    active.start() - 1
}

fn key_ids(keys: &[NewIdentityKey]) -> BTreeSet<KeyID> {
    keys.iter().map(|key| key.key.id()).collect()
}

fn sdk_at(sdk_version: u32, network_version: u32) -> Sdk {
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_version(PlatformVersion::get(sdk_version).unwrap())
        .build()
        .unwrap();
    sdk.mock_verified_protocol_version(network_version).unwrap();
    sdk
}

fn assert_refused_before_dispatch(error: &PlatformWalletError) {
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
}

#[test]
fn should_return_the_sdks_post_quantum_keys_where_the_network_admits_them() {
    let keys = new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, latest())
        .unwrap()
        .keys;
    let expected =
        derive_new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, PlatformVersion::latest())
            .expect("the SDK's keys");

    // The wallet registers the SDK's set as it is, its key exchange keys included
    assert_eq!(keys.len(), expected.len());
    for (key, expected) in keys.iter().zip(&expected) {
        assert_eq!(key.key, expected.public_key);
        assert_eq!(*key.private_key, *expected.private_key);
    }
    assert_eq!(
        keys.len(),
        usize::from(
            PlatformVersion::latest()
                .dpp
                .state_transitions
                .identities
                .max_public_keys_in_creation
        )
    );
    assert_eq!(
        keys[4].key,
        key_exchange_key(&SEED, NETWORK, IDENTITY_INDEX, 4)
            .expect("the key written to")
            .key
    );
    assert_eq!(
        keys[5].key,
        key_exchange_signing_key(&SEED, NETWORK, IDENTITY_INDEX, 5)
            .expect("the signing key")
            .key
    );
    for key in &keys[4..] {
        assert_eq!(key.private_key.len(), key.key.key_type().private_key_size());
    }
    for ((key, expected), &(_, _, key_type)) in keys.iter().zip(&expected).zip(&NEW_IDENTITY_KEYS) {
        assert_eq!(key.key, expected.public_key);
        assert_eq!(key.key.key_type(), key_type);
        assert_eq!(*key.private_key, *expected.private_key);
        assert_eq!(key.private_key.len(), key_type.private_key_size());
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
    refuse_keys_the_network_refuses(
        &keys_by_id(keys.iter().map(|key| &key.key)),
        latest(),
        latest(),
    )
    .unwrap();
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
    refuse_keys_the_network_refuses(&keys_by_id(keys.iter().map(|key| &key.key)), before, before)
        .unwrap();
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
            .unwrap()
            .is_empty()
    );
}

#[test]
fn should_refuse_a_key_count_past_the_hardened_range_before_deriving_any_key() {
    for key_count in [u32::MAX, (1 << 31) + 1] {
        let error =
            classical_new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, key_count).unwrap_err();
        assert_matches!(&error, PlatformWalletError::InvalidIdentityData(message)
                if message.contains("Invalid key index"));
    }
    assert!(ChildIndex::new((1 << 31) - 1).is_ok());
    assert_eq!(
        classical_new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, 3)
            .unwrap()
            .len(),
        3
    );
}

#[test]
fn should_refuse_a_network_version_this_build_does_not_know() {
    let error = new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, u32::MAX).unwrap_err();
    assert_matches!(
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
    assert_eq!(keys.len(), NEW_IDENTITY_KEYS.len() + 2);
    assert!(keys
        .iter()
        .zip(&NEW_IDENTITY_KEYS)
        .all(|(key, &(_, _, key_type))| key.key.key_type() == key_type));
    assert_eq!(
        keys[4..]
            .iter()
            .map(|key| key.key.key_type())
            .collect::<Vec<_>>(),
        vec![KeyType::ML_KEM_768_ECDH_P384, KeyType::ML_DSA_65_ECDSA_P384]
    );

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
    let sdk = dash_sdk::Sdk::new_mock();
    let error = new_identity_keys_now(&sdk, &SEED, NETWORK, IDENTITY_INDEX)
        .await
        .unwrap_err();
    assert_matches!(error.dispatched_source(), PlatformWalletError::Sdk(_));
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

    const WALLET_SEED: [u8; 64] = [7; 64];
    let wallet =
        wallet_with_signing_keys_on(dash_sdk::Sdk::new_mock(), Arc::new(NoPlatformPersistence))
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
                .unwrap()
        );
        assert!(
            keys.funding_minimum_credits
                >= IdentityCreateTransition::estimated_fee_for_keys(
                    &public_keys,
                    0,
                    platform_version
                )
                .unwrap()
        );
    }
}

/// The newest protocol version without the key exchange contract: below it a new identity may
/// still register the classical DashPay pair.
fn before_key_exchanges() -> u32 {
    (1..latest())
        .rev()
        .find(|version| !network_has_key_exchanges_at(*version).expect("a known version"))
        .expect("a version before key exchanges")
}

/// `keys` and, after them, the classical DashPay pair as a host registers it: two distinct
/// MEDIUM secp256k1 keys, ENCRYPTION then DECRYPTION, bound to DashPay's `contactRequest`
/// documents.
fn with_classical_dashpay_pair(keys: &NewIdentityKeys) -> Vec<IdentityPublicKey> {
    let bounds = ContractBounds::SingleContractDocumentType {
        id: SystemDataContract::Dashpay.id(),
        document_type_name: "contactRequest".to_string(),
    };
    let first_dashpay_key_id = keys.keys.len() as KeyID;
    let mut with_pair: Vec<IdentityPublicKey> =
        keys.keys.iter().map(|key| key.key.clone()).collect();
    let master = master_key_from_seed(NETWORK, &SEED).expect("the master key");
    for (key_id, purpose) in
        (first_dashpay_key_id..).zip([Purpose::ENCRYPTION, Purpose::DECRYPTION])
    {
        let key = ecdsa_new_identity_key(
            &master,
            NETWORK,
            IDENTITY_INDEX,
            key_id,
            purpose,
            SecurityLevel::MEDIUM,
            Some(bounds.clone()),
        )
        .expect("a DashPay key");
        assert_eq!(key.key.key_type(), KeyType::ECDSA_SECP256K1);
        with_pair.push(key.key);
    }
    with_pair
}

/// Where the network has no key exchange contract, the funding minimum a screen asks for
/// before any key is derived is that of the keys a wallet would get, whatever its seed; with
/// the DashPay pair it also counts the two MEDIUM secp256k1 keys bound to DashPay's
/// `contactRequest` documents a host adds, and nothing more: that set fills an identity
/// create, Platform takes it, and the wallet lets it through.
#[test]
fn should_price_the_classical_dashpay_pair_where_the_network_has_no_key_exchanges() {
    let version = before_key_exchanges();
    let platform_version = PlatformVersion::get(version).expect("a version");
    let keys = new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, version).expect("keys");
    assert_eq!(
        new_identity_funding_minimum(NETWORK, false, version).expect("a minimum"),
        keys.funding_minimum_credits
    );

    let with_pair = with_classical_dashpay_pair(&keys);
    let with_dashpay = new_identity_funding_minimum(NETWORK, true, version).expect("a minimum");
    assert_eq!(
        with_dashpay,
        IdentityCreateTransition::estimated_funding_for_keys(&with_pair, 0, platform_version)
            .expect("an estimate")
    );
    assert!(with_dashpay > keys.funding_minimum_credits);
    // The set priced is one an identity create takes: the six keys
    // `max_public_keys_in_creation` allows.
    refuse_keys_the_network_refuses(&keys_by_id(&with_pair), version, version)
        .unwrap_or_else(|e| panic!("Platform takes the set priced ({version}): {e}"));
    refuse_classical_dashpay_keys(version, &with_pair)
        .unwrap_or_else(|e| panic!("the wallet lets the pair through ({version}): {e}"));
    assert_eq!(
        with_pair.len(),
        usize::from(
            platform_version
                .dpp
                .state_transitions
                .identities
                .max_public_keys_in_creation
        ),
        "{version}"
    );
    let master = master_key_from_seed(NETWORK, &SEED).expect("the master key");
    let mut with_a_seventh_key = with_pair.clone();
    with_a_seventh_key.push(
        ecdsa_new_identity_key(
            &master,
            NETWORK,
            IDENTITY_INDEX,
            with_pair.len() as KeyID,
            Purpose::AUTHENTICATION,
            SecurityLevel::HIGH,
            None,
        )
        .expect("a seventh key")
        .key,
    );
    assert!(
        refuse_keys_the_network_refuses(&keys_by_id(&with_a_seventh_key), version, version)
            .is_err(),
        "a seventh key does not fit an identity create ({version})"
    );
}

/// Where the network has the key exchange contract, a new identity registers no classical
/// DashPay pair: the funding minimum counts it no more, with or without
/// `include_dashpay_keys`, and the set with it is refused by the wallet before anything is
/// funded, though Platform would take it.
#[test]
fn should_not_price_the_classical_dashpay_pair_where_the_network_has_key_exchanges() {
    let version = latest();
    assert!(network_has_key_exchanges_at(version).expect("a known version"));
    let keys = new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, version).expect("keys");
    for include_dashpay_keys in [false, true] {
        assert_eq!(
            new_identity_funding_minimum(NETWORK, include_dashpay_keys, version)
                .expect("a minimum"),
            keys.funding_minimum_credits,
            "include_dashpay_keys: {include_dashpay_keys}"
        );
    }

    // The pair after the four base keys, as a host adds it: the six keys Platform takes.
    let base = NewIdentityKeys {
        keys: keys
            .keys
            .into_iter()
            .take(NEW_IDENTITY_KEYS.len())
            .collect(),
        ..keys
    };
    let with_pair = with_classical_dashpay_pair(&base);
    refuse_keys_the_network_refuses(&keys_by_id(&with_pair), version, version)
        .unwrap_or_else(|e| panic!("Platform still takes the pair ({version}): {e}"));
    let refused = refuse_classical_dashpay_keys(version, &with_pair).expect_err("refused");
    assert!(
        matches!(
            refused.dispatched_source(),
            PlatformWalletError::NewIdentityClassicalDashPayKeys { key_ids, network_version }
                if *key_ids == vec![4, 5] && *network_version == version
        ),
        "{refused:?}"
    );
    assert_refused_before_dispatch(&refused);
}

/// The funding minimum hosts quote for a new identity at the latest protocol version, pinned:
/// the six keys a new identity registers there (the composite MASTER, the ML-DSA-44 HIGH, the
/// two type 5 CRITICAL keys, and the two keys for key exchanges), whatever the seed and with
/// or without `include_dashpay_keys`, in credits and in the whole duffs a host asks a lock to
/// hold (rounded up). A fee or key set change that moves it fails here, so the figure the
/// hosts show moves with it.
#[test]
fn should_pin_the_funding_minimum_of_the_six_keys_at_the_latest_protocol_version() {
    const SIX_KEYS_FUNDING_MINIMUM_CREDITS: Credits = 696_738_640;
    const SIX_KEYS_FUNDING_MINIMUM_DUFFS: u64 = 696_739;

    let version = latest();
    let keys = new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, version).expect("keys");
    assert_eq!(
        keys.keys
            .iter()
            .map(|key| (
                key.key.id(),
                key.key.key_type(),
                key.key.purpose(),
                key.key.security_level()
            ))
            .collect::<Vec<_>>(),
        vec![
            (
                0,
                KeyType::ML_DSA_65_ECDSA_P384,
                Purpose::AUTHENTICATION,
                SecurityLevel::MASTER
            ),
            (
                1,
                KeyType::ML_DSA_44,
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH
            ),
            (
                2,
                KeyType::ML_DSA_65,
                Purpose::AUTHENTICATION,
                SecurityLevel::CRITICAL
            ),
            (
                3,
                KeyType::ML_DSA_65,
                Purpose::TRANSFER,
                SecurityLevel::CRITICAL
            ),
            (
                4,
                KeyType::ML_KEM_768_ECDH_P384,
                Purpose::DECRYPTION,
                SecurityLevel::MEDIUM
            ),
            (
                5,
                KeyType::ML_DSA_65_ECDSA_P384,
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH
            ),
        ],
        "the six keys at protocol version {version}"
    );
    assert_eq!(
        keys.funding_minimum_credits, SIX_KEYS_FUNDING_MINIMUM_CREDITS,
        "the six keys' funding minimum at protocol version {version}"
    );
    for include_dashpay_keys in [false, true] {
        assert_eq!(
            new_identity_funding_minimum(NETWORK, include_dashpay_keys, version)
                .expect("a minimum"),
            SIX_KEYS_FUNDING_MINIMUM_CREDITS,
            "include_dashpay_keys: {include_dashpay_keys}"
        );
    }
    assert_eq!(
        SIX_KEYS_FUNDING_MINIMUM_CREDITS.div_ceil(CREDITS_PER_DUFF),
        SIX_KEYS_FUNDING_MINIMUM_DUFFS
    );
}

/// The key an identity holds for key exchanges is an `ML_KEM_768_ECDH_P384` DECRYPTION
/// key of MEDIUM security level bound to the key exchange contract's `keyExchange`
/// documents, which is what the SDK writes an exchange to, derived in the hardened tree
/// at the slot of its key id: the key a writer encapsulates to and the private key the
/// wallet opens the ciphertext with.
#[test]
fn should_derive_the_key_exchange_key_at_the_slot_of_its_key_id() {
    use dpp::util::ml_kem_768_ecdh_p384;

    let key_id: KeyID = 6;
    let key = key_exchange_key(&SEED, NETWORK, IDENTITY_INDEX, key_id)
        .expect("the key for key exchanges");
    assert_eq!(key.key.id(), key_id);
    assert_eq!(key.key.key_type(), KeyType::ML_KEM_768_ECDH_P384);
    assert_eq!(key.key.purpose(), Purpose::DECRYPTION);
    assert_eq!(key.key.security_level(), SecurityLevel::MEDIUM);
    assert_eq!(
        key.key.contract_bounds(),
        Some(&ContractBounds::SingleContractDocumentType {
            id: SystemDataContract::KeyExchange.id(),
            document_type_name: "keyExchange".to_string(),
        })
    );
    // The SDK counts it among the keys an exchange can be written to.
    let holder = dpp::identity::Identity::V0(dpp::identity::IdentityV0 {
        id: Identifier::default(),
        public_keys: [(key_id, key.key.clone())].into_iter().collect(),
        balance: 0,
        revision: 0,
    });
    assert_eq!(
        dash_sdk::platform::key_exchange::key_exchange_recipient_keys(&holder, 0)
            .map(|key| key.id())
            .collect::<Vec<_>>(),
        vec![key_id]
    );
    assert_eq!(
        key.key.data().len(),
        ml_kem_768_ecdh_p384::ENCAPSULATION_KEY_SIZE
    );
    assert_eq!(
        key.derivation_path,
        identity_key_derivation_path(
            NETWORK,
            KeyType::ML_KEM_768_ECDH_P384,
            IDENTITY_INDEX,
            key_id
        )
        .expect("the path")
    );

    // A secret encapsulated to the public key is the one the private key opens.
    let (ciphertext, shared_secret) = ml_kem_768_ecdh_p384::encapsulate_deterministic(
        key.key.data().as_slice(),
        &[0x33; ml_kem_768_ecdh_p384::ENCAPSULATION_RANDOMNESS_SIZE],
    )
    .expect("a sender encapsulates");
    let private_key: &[u8; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE] = key
        .private_key
        .as_slice()
        .try_into()
        .expect("a private key of 112 bytes");
    assert_eq!(
        *ml_kem_768_ecdh_p384::decapsulate(ciphertext.as_slice(), private_key)
            .expect("the private key opens it"),
        *shared_secret
    );

    // Another key id, and another identity, give another key.
    for (identity_index, other_key_id) in
        [(IDENTITY_INDEX, key_id + 1), (IDENTITY_INDEX + 1, key_id)]
    {
        assert_ne!(
            key_exchange_key(&SEED, NETWORK, identity_index, other_key_id)
                .expect("another key")
                .key
                .data(),
            key.key.data()
        );
    }
}

#[tokio::test]
async fn should_refuse_keys_an_sdk_pinned_below_their_version_cannot_build() {
    let pinned = before_post_quantum_keys();
    let sdk = sdk_at(pinned, latest());
    let error = new_identity_keys_now(&sdk, &SEED, NETWORK, IDENTITY_INDEX)
        .await
        .unwrap_err();
    assert_matches!(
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
    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::IdentityKeysNeedNewerSdkVersion { .. }
    );
}

async fn wallet_at_the_latest_version() -> (
    std::sync::Arc<crate::PlatformWalletManager<crate::test_support::NoopTestPersister>>,
    std::sync::Arc<crate::wallet::PlatformWallet>,
) {
    let (manager, wallet_id) = crate::test_support::test_platform_wallet_manager_on(
        sdk_at(latest(), latest()),
        std::sync::Arc::new(crate::test_support::NoopTestPersister),
    )
    .await;
    let wallet = manager.registered_wallet(&wallet_id).await;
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
    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::SeedMismatch { .. }
    );
    assert_refused_before_dispatch(&error);

    let seed =
        crate::seed_for_mnemonic(crate::test_support::TEST_PLATFORM_WALLET_MNEMONIC, "").unwrap();
    let keys = wallet
        .identity()
        .new_identity_keys_now(&seed, 0)
        .await
        .unwrap();
    assert_eq!(keys.keys.len(), NEW_IDENTITY_KEYS.len() + 2);
}

#[tokio::test]
async fn should_hand_the_keys_to_the_store_only_while_the_wallet_is_the_managers() {
    let seed =
        crate::seed_for_mnemonic(crate::test_support::TEST_PLATFORM_WALLET_MNEMONIC, "").unwrap();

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
    assert_matches!(error, PlatformWalletError::WalletRemovedBeforeKeysStored(_));
    assert_refused_before_dispatch(&error);
    assert_eq!(calls, 0);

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
    assert_matches!(error, PlatformWalletError::WalletRemovedBeforeKeysStored(_));
    assert_eq!(calls, 0);
    assert!(identity.refuse_if_wallet_replaced().await.is_err());
}

/// Keys handed back to the host go only from the wallet that is still current: a removed or
/// re-created wallet is refused before `hand_over` runs, and the current one hands every key.
#[tokio::test]
async fn should_hand_over_new_identity_keys_only_from_the_current_wallet() {
    let seed =
        crate::seed_for_mnemonic(crate::test_support::TEST_PLATFORM_WALLET_MNEMONIC, "").unwrap();
    let (manager, wallet) = wallet_at_the_latest_version().await;
    let identity = wallet.identity().clone();
    let keys = identity.new_identity_keys_now(&seed, 0).await.unwrap();
    let count = keys.keys.len();
    let handed = identity
        .hand_over_new_identity_keys(keys.keys, |keys| keys.len())
        .await
        .expect("handed over");
    assert_eq!(handed, count);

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
        .hand_over_new_identity_keys(keys.keys, |_| calls += 1)
        .await
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::WalletRemovedBeforeKeysStored(_));
    assert_refused_before_dispatch(&error);
    assert_eq!(calls, 0);
}

#[tokio::test]
async fn should_stop_at_the_first_key_the_store_refuses() {
    let seed =
        crate::seed_for_mnemonic(crate::test_support::TEST_PLATFORM_WALLET_MNEMONIC, "").unwrap();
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
    assert_matches!(error, PlatformWalletError::Persistence(_));
    assert_eq!(calls, 1);
}

/// A new identity takes the classical DashPay pair only where the network has no key exchange
/// contract, and the keys decided at a version give the same answer as the rule itself. A
/// version this build does not know is refused, as made before anything was dispatched.
#[test]
fn should_take_the_classical_dashpay_pair_only_where_the_network_has_no_key_exchanges() {
    let before = before_post_quantum_keys();
    assert!(new_identity_takes_classical_dashpay_keys(before).expect("known"));
    assert!(!new_identity_takes_classical_dashpay_keys(latest()).expect("known"));
    for network_version in [before, latest()] {
        let keys =
            new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, network_version).expect("keys");
        assert_eq!(
            keys.takes_classical_dashpay_keys().expect("known"),
            new_identity_takes_classical_dashpay_keys(network_version).expect("known"),
            "protocol version {network_version}"
        );
    }

    let error = new_identity_takes_classical_dashpay_keys(latest() + 1000)
        .expect_err("a version this build does not know");
    assert!(matches!(error.payment_delivery(), PaymentDelivery::NotSent));
}
