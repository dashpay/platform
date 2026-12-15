use super::*;
use crate::PaymentDelivery;
use dash_sdk::platform::identity_keys::{derive_identity_key, NEW_IDENTITY_KEYS};
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::version::PlatformVersion;
use key_wallet::bip32::{ExtendedPrivKey, ExtendedPubKey, KeyDerivationType};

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

/// The newest protocol version this build knows.
fn latest() -> u32 {
    PlatformVersion::latest().protocol_version
}

/// The protocol version before the first one an identity create carrying the SDK's set is
/// active at, by dpp's activation rule.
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

/// The key ids of `keys`.
fn key_ids(keys: &[NewIdentityKey]) -> BTreeSet<KeyID> {
    keys.iter().map(|key| key.key.id()).collect()
}

/// A mock SDK that builds at protocol version `sdk_version`, on a network a verified answer
/// showed at `network_version`. An unpinned SDK a verified answer reached builds at least
/// at the network's version; a pin holds it where it is.
fn sdk_at(sdk_version: u32, network_version: u32) -> Sdk {
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_version(PlatformVersion::get(sdk_version).expect("a version"))
        .build()
        .expect("a mock SDK");
    sdk.mock_verified_protocol_version(network_version)
        .expect("a mock SDK");
    sdk
}

fn assert_refused_before_dispatch(error: &PlatformWalletError) {
    assert_eq!(
        error.payment_delivery(),
        PaymentDelivery::NotSent,
        "{error:?}"
    );
}

/// Where the network admits them, a new identity registers the SDK's post-quantum keys (an
/// `ML_DSA_65_ECDSA_P384` MASTER key, an `ML_DSA_44` HIGH key and two `ML_DSA_65` keys)
/// exactly as the SDK derives them, at the paths the SDK derives them at, each private key of
/// its type's size, followed where the network has the key exchange contract by the two keys
/// for key exchanges at ids 4 and 5; the six pass the SDK's admission rule there and fill an
/// identity create.
#[test]
fn should_return_the_sdks_post_quantum_keys_where_the_network_admits_them() {
    let keys = new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, latest())
        .expect("keys")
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
        .expect("the SDK's key")
        .path;
        assert_eq!(key.derivation_path.to_string(), sdk_path);
    }
    check_identity_create_keys(latest(), keys.iter().map(|key| &key.key))
        .expect("the network takes them");
}

/// Before the network admits `ML_DSA_65` keys, a new identity registers the classical set:
/// byte for byte the keys, roles and paths the iOS derive-and-persist export derived from a
/// master key built from the seed, and they pass the admission rule there.
#[test]
fn should_return_the_classical_set_before_the_network_admits_post_quantum_keys() {
    let before = before_post_quantum_keys();
    let keys = new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, before)
        .expect("keys")
        .keys;

    let master = ExtendedPrivKey::new_master(NETWORK, &SEED).expect("a master key");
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
        .expect("a path");
        let derived = master.derive_priv(&path).expect("a derived key");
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
    check_identity_create_keys(before, keys.iter().map(|key| &key.key))
        .expect("the network takes them");
}

/// The classical set's table goes on past the keys a new identity registers: a further
/// key is a HIGH authentication key.
#[test]
fn should_give_classical_keys_past_the_set_the_high_authentication_role() {
    let keys = classical_new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, 6).expect("keys");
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

/// A count whose last key would be at a key index of 2^31 or more is refused before any key
/// is derived (without the check, these counts would derive two billion keys before the
/// derivation refused the last), while the last hardened index stays valid and a small
/// count derives its keys.
#[test]
fn should_refuse_a_key_count_past_the_hardened_range_before_deriving_any_key() {
    for key_count in [u32::MAX, (1 << 31) + 1] {
        let error = classical_new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, key_count)
            .expect_err("past the hardened range");
        assert!(
            matches!(&error, PlatformWalletError::InvalidIdentityData(message)
                if message.contains("Invalid key index")),
            "{error:?}"
        );
    }
    assert!(ChildIndex::new((1 << 31) - 1).is_ok());
    assert_eq!(
        classical_new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, 3)
            .expect("keys")
            .len(),
        3
    );
}

/// A version this build has no tables for is refused, before anything was dispatched.
#[test]
fn should_refuse_a_network_version_this_build_does_not_know() {
    let error = new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, u32::MAX)
        .expect_err("an unknown version is refused");
    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::NetworkProtocolVersionUnsupported { network, .. }
                if *network == u32::MAX
        ),
        "{error:?}"
    );
    assert_refused_before_dispatch(&error);
}

/// An identity index the derivation refuses is refused, before anything was dispatched.
#[test]
fn should_refuse_an_identity_index_the_derivation_refuses() {
    let error = new_identity_keys(&SEED, NETWORK, 1 << 31, latest())
        .expect_err("a hardened index is refused");
    assert_refused_before_dispatch(&error);
}

/// At the version a mock SDK takes as the network's, the keys are the set that version
/// admits.
#[tokio::test]
async fn should_return_the_keys_of_the_version_the_network_proves() {
    let sdk = sdk_at(latest(), latest());
    let keys = new_identity_keys_now(&sdk, &SEED, NETWORK, IDENTITY_INDEX)
        .await
        .expect("keys")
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
        .expect("keys")
        .keys;
    assert_eq!(keys.len(), CLASSICAL_NEW_IDENTITY_KEY_COUNT as usize);
    assert!(keys
        .iter()
        .all(|key| key.key.key_type() == KeyType::ECDSA_SECP256K1));
}

/// A network whose version cannot be proved gets no keys: the refusal is made before
/// anything was dispatched.
#[tokio::test]
async fn should_refuse_when_the_networks_version_cannot_be_proved() {
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .build()
        .expect("a mock SDK");
    let error = new_identity_keys_now(&sdk, &SEED, NETWORK, IDENTITY_INDEX)
        .await
        .expect_err("no version was proved");
    assert!(
        matches!(error.dispatched_source(), PlatformWalletError::Sdk(_)),
        "{error:?}"
    );
    assert_refused_before_dispatch(&error);
}

/// The SDK's keys verify against the seed that derived them and not against another; the
/// classical keys take their breadcrumb by type, so they are never checked.
#[test]
fn should_verify_the_post_quantum_keys_against_the_seed_that_derived_them() {
    let keys = new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, latest())
        .expect("keys")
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
        .expect("keys")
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

/// The seed is asked for only when a key needs the check, and a seed that cannot be read, or
/// that is not this wallet's, verifies nothing: another wallet's seed is not used even for
/// keys it derived itself.
#[tokio::test]
async fn should_ask_for_the_seed_only_when_a_key_needs_the_check() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use crate::wallet::identity::network::signing_key::tests::wallet_with_signing_keys_on;
    use crate::wallet::persister::NoPlatformPersistence;

    // The seed of the wallet `wallet_with_signing_keys_on` creates.
    const WALLET_SEED: [u8; 64] = [7; 64];
    let wallet = wallet_with_signing_keys_on(
        dash_sdk::SdkBuilder::new_mock()
            .build()
            .expect("a mock SDK"),
        Arc::new(NoPlatformPersistence),
    )
    .await;
    let wallet = wallet.identity();
    let network = wallet.sdk.network;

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
    .expect("keys")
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
    assert_eq!(asked.load(Ordering::SeqCst), 0, "no key needs the seed");

    let post_quantum = new_identity_keys(&WALLET_SEED, network, IDENTITY_INDEX, latest())
        .expect("keys")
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
        .expect("keys")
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

/// The keys come with the credits an asset lock funding them must hold: the estimate for
/// that very set at the network's version, the fee where it is above the processing floor
/// (the post-quantum set) and the floor where the fee is below it (the classical set).
#[test]
fn should_give_the_keys_the_funding_minimum_the_estimate_gives_them() {
    for version in [latest(), before_post_quantum_keys()] {
        let platform_version = PlatformVersion::get(version).expect("a version");
        let keys = new_identity_keys(&SEED, NETWORK, IDENTITY_INDEX, version).expect("keys");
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
    check_identity_create_keys(version, &with_pair)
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
        check_identity_create_keys(version, &with_a_seventh_key).is_err(),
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
    check_identity_create_keys(version, &with_pair)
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
    const SIX_KEYS_FUNDING_MINIMUM_CREDITS: Credits = 514_610_140;
    const SIX_KEYS_FUNDING_MINIMUM_DUFFS: u64 = 514_611;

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

/// An SDK pinned below the version that brought the post-quantum key type, on a network
/// that admits them, gets no keys, and no minimum: it could not build the create. The
/// refusal is typed, made before anything was dispatched, and the classical set the network
/// refuses is never given instead.
#[tokio::test]
async fn should_refuse_keys_an_sdk_pinned_below_their_version_cannot_build() {
    let pinned = before_post_quantum_keys();
    let sdk = sdk_at(pinned, latest());
    let error = new_identity_keys_now(&sdk, &SEED, NETWORK, IDENTITY_INDEX)
        .await
        .expect_err("the SDK cannot build the keys");
    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::IdentityKeysNeedNewerSdkVersion {
                sdk_version,
                network_version,
                active_from,
            } if *sdk_version == pinned
                && *network_version == latest()
                && *active_from == pinned + 1
        ),
        "{error:?}"
    );
    assert_refused_before_dispatch(&error);

    let error = new_identity_funding_minimum_now(&sdk, NETWORK, true)
        .await
        .expect_err("no minimum either");
    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::IdentityKeysNeedNewerSdkVersion { .. }
        ),
        "{error:?}"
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
    let wallet = manager.get_wallet(&wallet_id).await.expect("the wallet");
    (manager, wallet)
}

/// The seed a resolver gives must be the wallet's: another wallet's seed, which a resolver
/// mapped to the wrong wallet gives, derives no keys for this one.
#[tokio::test]
async fn should_refuse_to_derive_the_keys_of_a_wallet_from_another_wallets_seed() {
    let (_manager, wallet) = wallet_at_the_latest_version().await;
    let error = wallet
        .identity()
        .new_identity_keys_now(&[0x11; 64], 0)
        .await
        .expect_err("another wallet's seed");
    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::SeedMismatch { .. }
        ),
        "{error:?}"
    );
    assert_refused_before_dispatch(&error);

    let seed = crate::seed_for_mnemonic(crate::test_support::TEST_PLATFORM_WALLET_MNEMONIC, "")
        .expect("the wallet's seed");
    let keys = wallet
        .identity()
        .new_identity_keys_now(&seed, 0)
        .await
        .expect("the wallet's own seed");
    assert_eq!(keys.keys.len(), NEW_IDENTITY_KEYS.len() + 2);
}

/// The host's store gets every key, in order, while the wallet is the one the manager
/// holds, and nothing once it was removed or re-created: the keys come back without their
/// private keys.
#[tokio::test]
async fn should_hand_the_keys_to_the_store_only_while_the_wallet_is_the_managers() {
    let seed = crate::seed_for_mnemonic(crate::test_support::TEST_PLATFORM_WALLET_MNEMONIC, "")
        .expect("the wallet's seed");

    let (_manager, wallet) = wallet_at_the_latest_version().await;
    let keys = wallet
        .identity()
        .new_identity_keys_now(&seed, 0)
        .await
        .expect("keys");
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
        .expect("stored");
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
    let keys = identity
        .new_identity_keys_now(&seed, 0)
        .await
        .expect("keys");
    manager
        .remove_wallet(&wallet.wallet_id())
        .await
        .expect("removed");
    let mut calls = 0;
    let error = identity
        .persist_new_identity_keys(keys.keys, |_| {
            calls += 1;
            Ok(())
        })
        .await
        .expect_err("the wallet is gone");
    assert!(
        matches!(error, PlatformWalletError::WalletRemovedBeforeKeysStored(_)),
        "{error:?}"
    );
    assert_refused_before_dispatch(&error);
    assert_eq!(calls, 0);

    // Re-created under its id after the keys were derived.
    let (manager, wallet) = wallet_at_the_latest_version().await;
    let identity = wallet.identity().clone();
    let keys = identity
        .new_identity_keys_now(&seed, 0)
        .await
        .expect("keys");
    manager
        .remove_wallet(&wallet.wallet_id())
        .await
        .expect("removed");
    manager
        .create_wallet_from_seed_bytes(
            NETWORK,
            &seed,
            key_wallet::wallet::initialization::WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("re-created");
    let mut calls = 0;
    let error = identity
        .persist_new_identity_keys(keys.keys, |_| {
            calls += 1;
            Ok(())
        })
        .await
        .expect_err("another wallet now holds the id");
    assert!(
        matches!(error, PlatformWalletError::WalletRemovedBeforeKeysStored(_)),
        "{error:?}"
    );
    assert_eq!(calls, 0);
    assert!(identity.refuse_if_wallet_replaced().await.is_err());
}

/// A store that fails ends the hand-over with its failure: no later key reaches it.
#[tokio::test]
async fn should_stop_at_the_first_key_the_store_refuses() {
    let seed = crate::seed_for_mnemonic(crate::test_support::TEST_PLATFORM_WALLET_MNEMONIC, "")
        .expect("the wallet's seed");
    let (_manager, wallet) = wallet_at_the_latest_version().await;
    let keys = wallet
        .identity()
        .new_identity_keys_now(&seed, 0)
        .await
        .expect("keys");
    let mut calls = 0;
    let error = wallet
        .identity()
        .persist_new_identity_keys(keys.keys, |_| {
            calls += 1;
            Err(PlatformWalletError::Persistence("refused".to_string()))
        })
        .await
        .expect_err("the store refused");
    assert!(matches!(error, PlatformWalletError::Persistence(_)));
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
