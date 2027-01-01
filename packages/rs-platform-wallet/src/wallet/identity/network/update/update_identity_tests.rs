use super::*;
use crate::error::PaymentDelivery;
use crate::test_support::prelude::*;
use crate::test_support::signing::{wallet_with_signing_keys_on, CapturingStore};
use crate::test_support::RecordingPersister;
use crate::wallet::identity::network::identity_handle::derive_identity_key_from_seed;
use crate::wallet::identity::network::KeyDisableRefusal;
use async_trait::async_trait;
use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
use dpp::address_funds::AddressWitness;
use dpp::consensus::codes::ErrorWithCode;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::fee::Credits;
use dpp::util::ecdsa_p384;
use dpp::{
    identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0, ProtocolError,
};
use std::sync::atomic::Ordering;
use zeroize::Zeroizing;

async fn cached_identity(wallet: &IdentityWallet, identity_id: &Identifier) -> Identity {
    let wm = wallet.core.wallet_manager.read().await;
    wm.info(&wallet.core.wallet_id)
        .identity_manager
        .identity(identity_id)
        .unwrap()
        .identity
        .clone()
}

async fn wallet_at_revision(revision: u64) -> Arc<PlatformWallet> {
    wallet_at_revision_on(revision, Arc::new(NoPlatformPersistence)).await
}

async fn wallet_at_revision_on<P: PlatformWalletPersistence + 'static>(
    revision: u64,
    persistence: Arc<P>,
) -> Arc<PlatformWallet> {
    let wallet = wallet_with_signing_keys_on(dash_sdk::Sdk::new_mock(), persistence).await;
    {
        let identity_wallet = wallet.identity();
        let mut wm = identity_wallet.core.wallet_manager.write().await;
        let managed = wm
            .info_mut(&identity_wallet.core.wallet_id)
            .identity_manager
            .managed_identity_mut(&Identifier::default())
            .unwrap();
        managed.identity.add_public_key(
            IdentityPublicKeyV0 {
                id: 0,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::MASTER,
                key_type: KeyType::ECDSA_SECP256K1,
                data: vec![0; KeyType::ECDSA_SECP256K1.default_size()].into(),
                ..Default::default()
            }
            .into(),
        );
        managed.identity.set_revision(revision);
    }
    wallet
}

/// A signer an update must not reach: it fails the test if asked to sign.
#[derive(Debug)]
struct NeverSigns;

#[async_trait]
impl Signer<IdentityPublicKey> for NeverSigns {
    async fn sign(
        &self,
        _key: &IdentityPublicKey,
        _data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        panic!("the update is refused before anything is signed")
    }

    async fn sign_create_witness(
        &self,
        _key: &IdentityPublicKey,
        _data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        panic!("the update is refused before anything is signed")
    }

    fn can_sign_with(&self, _key: &IdentityPublicKey) -> bool {
        true
    }
}

/// An update is checked against the identity as the network holds it now, read at its
/// start: one that adds a key at an id the identity holds there (another device added a
/// key at it since the addition was planned, or an earlier update that landed without its
/// confirmation added this one), or a key the identity holds under another id, is refused
/// before anything is signed. The network would refuse it in a block, after the fee.
#[tokio::test]
async fn should_refuse_an_update_adding_a_key_the_identity_already_holds() {
    let identity_id = Identifier::default();
    let wallet = wallet_at_revision(4).await;
    let mut on_the_network = cached_identity(wallet.identity(), &identity_id).await;
    // The secp256k1 generator, a point a hash can be taken of
    let point = hex::decode("0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")
        .expect("hex");
    let mut added_elsewhere = key_3();
    added_elsewhere.set_data(point.clone().into());
    let held_hash = added_elsewhere
        .public_key_hash()
        .expect("a secp256k1 key has a hash");
    on_the_network.add_public_key(added_elsewhere);
    on_the_network.set_revision(5);
    let mut sdk = dash_sdk::Sdk::clone(&wallet.identity().core.sdk);
    sdk.mock()
        .expect_fetch(identity_id, Some(on_the_network))
        .await
        .expect("the identity read");

    // A key at an id taken since
    let refused = wallet
        .identity()
        .update_identity_with_external_signer(
            &identity_id,
            vec![key_3()],
            &[],
            vec![],
            &NeverSigns,
            None,
            None,
        )
        .await;
    assert!(
        matches!(
            &refused,
            Err(PlatformWalletError::IdentityUpdateKeysAlreadyHeld { key_ids, .. })
                if key_ids == &vec![3]
        ),
        "{refused:?}"
    );

    // The key it holds at 3, added again under another id
    let mut same_key_elsewhere = key_3();
    same_key_elsewhere.set_id(7);
    same_key_elsewhere.set_data(point.into());
    let refused = wallet
        .identity()
        .update_identity_with_external_signer(
            &identity_id,
            vec![same_key_elsewhere],
            &[],
            vec![],
            &NeverSigns,
            None,
            None,
        )
        .await;
    assert!(
        matches!(
            &refused,
            Err(PlatformWalletError::IdentityUpdateKeysAlreadyHeld { key_ids, .. })
                if key_ids == &vec![7]
        ),
        "{refused:?}"
    );

    // The same key as an ECDSA_HASH160 key carrying its hash, at a free id: Drive
    // indexes keys by that hash
    let as_its_hash: IdentityPublicKey = IdentityPublicKeyV0 {
        id: 8,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::HIGH,
        key_type: KeyType::ECDSA_HASH160,
        data: held_hash.to_vec().into(),
        ..Default::default()
    }
    .into();
    let refused_hash = wallet
        .identity()
        .update_identity_with_external_signer(
            &identity_id,
            vec![as_its_hash],
            &[],
            vec![],
            &NeverSigns,
            None,
            None,
        )
        .await;
    assert!(
        matches!(
            &refused_hash,
            Err(PlatformWalletError::IdentityUpdateKeysAlreadyHeld { key_ids, .. })
                if key_ids == &vec![8]
        ),
        "{refused_hash:?}"
    );
    assert_eq!(
        refused.expect_err("refused").payment_delivery(),
        PaymentDelivery::NotSent
    );
}

/// The mock SDK knows no nonce and the signer panics, so the refusal comes before both.
#[tokio::test]
async fn should_refuse_to_disable_the_last_key_of_a_level_before_anything_is_signed() {
    let identity_id = Identifier::default();
    let wallet = wallet_at_revision(4).await;
    let mut on_the_network = Identity::default_versioned(PlatformVersion::latest()).unwrap();
    for (id, purpose, security_level) in [
        (0, Purpose::AUTHENTICATION, SecurityLevel::MASTER),
        (1, Purpose::AUTHENTICATION, SecurityLevel::HIGH),
        (2, Purpose::AUTHENTICATION, SecurityLevel::CRITICAL),
        (3, Purpose::TRANSFER, SecurityLevel::CRITICAL),
    ] {
        on_the_network.add_public_key(
            IdentityPublicKeyV0 {
                id,
                purpose,
                security_level,
                key_type: KeyType::ECDSA_SECP256K1,
                data: vec![id as u8; KeyType::ECDSA_SECP256K1.default_size()].into(),
                ..Default::default()
            }
            .into(),
        );
    }
    on_the_network.set_revision(5);
    let mut sdk = dash_sdk::Sdk::clone(&wallet.identity().core.sdk);
    sdk.mock()
        .expect_fetch(identity_id, Some(on_the_network.clone()))
        .await
        .expect("the identity read");

    let last_critical = KeyDisableRefusal::LastAuthenticationKey {
        key_id: 2,
        security_level: SecurityLevel::CRITICAL,
    };
    for (key_id, expected) in [
        (2, last_critical.clone()),
        (3, KeyDisableRefusal::LastTransferKey { key_id: 3 }),
    ] {
        let refused = wallet
            .identity()
            .update_identity_with_external_signer(
                &identity_id,
                vec![],
                &[],
                vec![key_id],
                &NeverSigns,
                None,
                None,
            )
            .await
            .expect_err("refused");
        assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
        assert_matches!(refused, PlatformWalletError::IdentityKeyDisableRefused(refusal)
            if refusal == expected);
        assert_eq!(
            wallet
                .identity()
                .key_disable_refusal(&identity_id, key_id)
                .await
                .expect("held"),
            Some(expected)
        );
    }

    let refused = wallet
        .identity()
        .update_identity_with_signer(&on_the_network, &0, vec![], vec![2], &NeverSigns, None)
        .await
        .expect_err("refused");
    assert!(refused.to_string().contains(&last_critical.to_string()));

    // Another transfer key remains, but whether its type is stopped cannot be read.
    let mut two_transfer_keys = on_the_network;
    two_transfer_keys.add_public_key(
        IdentityPublicKeyV0 {
            id: 4,
            purpose: Purpose::TRANSFER,
            security_level: SecurityLevel::CRITICAL,
            key_type: KeyType::ML_DSA_65,
            data: vec![4; KeyType::ML_DSA_65.default_size()].into(),
            ..Default::default()
        }
        .into(),
    );
    let wallet = wallet_at_revision(4).await;
    let mut sdk = dash_sdk::Sdk::clone(&wallet.identity().core.sdk);
    sdk.mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
        .unwrap();
    sdk.mock()
        .expect_fetch(identity_id, Some(two_transfer_keys))
        .await
        .expect("the identity read");
    let unread = wallet
        .identity()
        .update_identity_with_external_signer(
            &identity_id,
            vec![],
            &[],
            vec![3],
            &NeverSigns,
            None,
            None,
        )
        .await
        .expect_err("the switches could not be read");
    assert_eq!(unread.payment_delivery(), PaymentDelivery::NotSent);
    assert!(
        unread.to_string().contains("GetEmergencySwitches"),
        "{unread}"
    );
}

/// An SDK still building at an older version than the network runs counts the added key by the
/// network's: the update passes the check and stops at the nonce the mock does not know.
#[tokio::test]
async fn should_count_a_replacement_active_on_the_network_with_a_supplied_identity() {
    let added_in = KeyType::ML_DSA_65.initial_protocol_version();
    let mut identity = Identity::default_versioned(PlatformVersion::latest()).unwrap();
    let mut held = key_3();
    held.set_id(1);
    identity.add_public_key(held);
    let mut replacement = key_3();
    replacement.set_key_type(KeyType::ML_DSA_65);
    replacement.set_data(vec![5; KeyType::ML_DSA_65.default_size()].into());
    for (network, refused) in [(added_in - 1, true), (added_in, false)] {
        let sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::get(added_in - 1).unwrap())
            .build()
            .unwrap();
        sdk.mock_verified_protocol_version(network).unwrap();
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        let error = wallet
            .identity()
            .update_identity_with_signer(
                &identity,
                &0,
                vec![replacement.clone()],
                vec![1],
                &NeverSigns,
                None,
            )
            .await
            .expect_err("no nonce");
        assert_eq!(
            error.to_string().contains("last HIGH authentication key"),
            refused,
            "network at {network}: {error}"
        );
    }
}

fn key_3() -> IdentityPublicKey {
    IdentityPublicKeyV0 {
        id: 3,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::HIGH,
        key_type: KeyType::ECDSA_SECP256K1,
        data: vec![3; KeyType::ECDSA_SECP256K1.default_size()].into(),
        ..Default::default()
    }
    .into()
}

/// What the update's wait established reaches the caller whole, and the keys the update
/// added are taken into the wallet's copy of the identity as before.
#[tokio::test]
async fn should_return_the_evidence_of_an_identity_updates_wait_and_take_its_keys() {
    use crate::write_evidence::test_waits::{full_wait, identity_with_balance};

    let identity_id = Identifier::default();
    let added = key_3();
    let wallet = wallet_at_revision(4).await;
    let wallet = wallet.identity();

    let written = wallet
        .settle_landed_update(
            full_wait(identity_with_balance(5)),
            &identity_id,
            Some(0),
            5,
            vec![added.clone()],
            &[],
            vec![],
            None,
        )
        .await
        .expect("the update is taken");

    assert_eq!(
        written,
        Written {
            value: (),
            evidence: WriteEvidence::waited(WriteStep::IdentityUpdate, full_wait(())),
        }
    );
    let identity = cached_identity(wallet, &identity_id).await;
    assert_eq!(identity.revision(), 5);
    assert_eq!(identity.public_keys().get(&3), Some(&added));
}

#[tokio::test]
async fn should_take_a_landed_update_only_into_a_cache_behind_it() {
    let identity_id = Identifier::default();
    let added = key_3();
    let wallet = wallet_at_revision(4).await;
    let wallet = wallet.identity();
    wallet
        .apply_landed_update(
            &identity_id,
            Some(0),
            5,
            vec![added.clone()],
            &[],
            vec![],
            None,
        )
        .await
        .unwrap();
    let identity = cached_identity(wallet, &identity_id).await;
    assert_eq!(identity.revision(), 5);
    assert_eq!(identity.public_keys().get(&3), Some(&added));

    let wallet = wallet_at_revision(4).await;
    let wallet = wallet.identity();
    wallet
        .apply_landed_update(&identity_id, Some(0), 5, vec![], &[], vec![1], None)
        .await
        .unwrap();
    let identity = cached_identity(wallet, &identity_id).await;
    assert_eq!(identity.revision(), 5);
    assert!(identity.public_keys()[&1].disabled_at().is_some());

    for cached in [5, 6] {
        let wallet = wallet_at_revision(cached).await;
        let wallet = wallet.identity();
        {
            let mut wm = wallet.core.wallet_manager.write().await;
            wm.info_mut(&wallet.core.wallet_id)
                .managed_mut(&identity_id)
                .identity
                .add_public_key(added.clone());
        }
        let before = cached_identity(wallet, &identity_id).await;
        wallet
            .apply_landed_update(
                &identity_id,
                Some(0),
                5,
                vec![added.clone()],
                &[],
                vec![1],
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            cached_identity(wallet, &identity_id).await,
            before,
            "cached at {cached}"
        );
    }
}

#[tokio::test]
async fn should_store_an_added_key_with_its_breadcrumb_when_the_cache_is_ahead() {
    let identity_id = Identifier::default();
    let store = Arc::new(CapturingStore::default());
    let wallet = wallet_at_revision_on(6, store.clone()).await;
    let wallet = wallet.identity();
    let mut disabled = key_3();
    disabled.set_disabled_at(1);
    {
        let mut wm = wallet.core.wallet_manager.write().await;
        wm.info_mut(&wallet.core.wallet_id)
            .managed_mut(&identity_id)
            .identity
            .add_public_key(disabled.clone());
    }
    wallet
        .apply_landed_update(&identity_id, Some(0), 5, vec![key_3()], &[], vec![], None)
        .await
        .unwrap();
    let identity = cached_identity(wallet, &identity_id).await;
    assert_eq!(identity.revision(), 6);
    assert_eq!(identity.public_keys()[&3], disabled);
    let stored = store.stored_key(identity_id, 3).unwrap();
    assert_eq!(stored.public_key, disabled);
    assert_eq!(stored.wallet_id, Some(wallet.core.wallet_id));
    assert_eq!(
        stored
            .derivation_indices
            .map(|indices| (indices.identity_index, indices.key_index)),
        Some((0, 3))
    );

    let store = Arc::new(CapturingStore::default());
    let wallet = wallet_at_revision_on(5, store.clone()).await;
    let wallet = wallet.identity();
    wallet
        .apply_landed_update(&identity_id, Some(0), 5, vec![key_3()], &[], vec![], None)
        .await
        .unwrap();
    let identity = cached_identity(wallet, &identity_id).await;
    assert_eq!(identity.revision(), 5);
    assert_eq!(identity.public_keys().get(&3), Some(&key_3()));
    let stored = store.stored_key(identity_id, 3).unwrap();
    assert!(stored.derivation_indices.is_some());
}

/// The wallet slot an external key's id names derives another key, so the key is stored without
/// those coordinates, whether the cache was behind the update or already past it, and a later
/// disable gives it none either. A key the wallet derived, added by the same update, keeps its.
#[tokio::test]
async fn should_store_only_an_external_added_key_without_its_slots_breadcrumb() {
    let identity_id = Identifier::default();
    let browser_key: IdentityPublicKey = IdentityPublicKeyV0 {
        id: 4,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::HIGH,
        key_type: KeyType::ECDSA_HASH160,
        data: vec![4; KeyType::ECDSA_HASH160.default_size()].into(),
        ..Default::default()
    }
    .into();
    for cached in [4, 5] {
        let store = Arc::new(CapturingStore::default());
        let wallet = wallet_at_revision_on(cached, store.clone()).await;
        let wallet = wallet.identity();
        wallet
            .apply_landed_update(
                &identity_id,
                Some(0),
                5,
                vec![key_3(), browser_key.clone()],
                &[4],
                vec![],
                None,
            )
            .await
            .unwrap();

        let external = store.stored_key(identity_id, 4).unwrap();
        assert_eq!(external.public_key, browser_key, "cached at {cached}");
        assert_eq!(external.wallet_id, None, "cached at {cached}");
        assert_eq!(external.derivation_indices, None, "cached at {cached}");
        assert_eq!(
            cached_identity(wallet, &identity_id).await.public_keys()[&4],
            browser_key,
            "cached at {cached}"
        );
        let derived = store.stored_key(identity_id, 3).unwrap();
        assert_eq!(derived.wallet_id, Some(wallet.core.wallet_id));
        assert_eq!(
            derived
                .derivation_indices
                .map(|indices| (indices.identity_index, indices.key_index)),
            Some((0, 3)),
            "cached at {cached}"
        );

        wallet
            .apply_landed_update(&identity_id, Some(0), 6, vec![], &[], vec![4], None)
            .await
            .unwrap();
        let disabled = store.stored_key(identity_id, 4).unwrap();
        assert!(disabled.public_key.disabled_at().is_some());
        assert_eq!(disabled.wallet_id, None, "cached at {cached}");
        assert_eq!(disabled.derivation_indices, None, "cached at {cached}");
    }
}

/// An added post-quantum key takes the coordinates of its slot when it is the key the wallet's
/// seed derives there, whether the cache was behind the update or already past it. A key derived
/// at another slot, one the caller names external, and every one of them when the seed cannot be
/// read, are stored without.
#[tokio::test]
async fn should_link_an_added_post_quantum_key_only_to_the_slot_that_derives_it() {
    const WALLET_SEED: [u8; 64] = [7; 64];
    let identity_id = Identifier::default();
    let resolve = || -> WalletResult<Zeroizing<[u8; 64]>> { Ok(Zeroizing::new(WALLET_SEED)) };
    let locked = || -> WalletResult<Zeroizing<[u8; 64]>> {
        Err(PlatformWalletError::KeyDerivation("locked".to_string()))
    };
    let another = || -> WalletResult<Zeroizing<[u8; 64]>> { Ok(Zeroizing::new([8; 64])) };
    for key_type in [
        KeyType::ML_DSA_44,
        KeyType::ML_DSA_65,
        KeyType::ECDSA_P384,
        KeyType::ML_KEM_768_ECDH_P384,
    ] {
        let network = wallet_at_revision(4).await.identity().core.sdk.network;
        let key_from_slot = |id: KeyID, slot: u32| -> IdentityPublicKey {
            IdentityPublicKeyV0 {
                id,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::HIGH,
                key_type,
                data: derive_identity_key_from_seed(&WALLET_SEED, network, key_type, 0, slot)
                    .unwrap()
                    .public_key_data
                    .into(),
                ..Default::default()
            }
            .into()
        };
        let added = vec![
            key_from_slot(3, 3),
            key_from_slot(4, 9),
            key_from_slot(5, 5),
        ];
        let readers: [Option<IdentityKeySeedResolver<'_>>; 4] =
            [Some(&resolve), Some(&locked), Some(&another), None];
        for (reader, key_seed) in readers.into_iter().enumerate() {
            // Only the first reads this wallet's seed.
            let expected = (reader == 0).then_some((0, 3));
            for cached in [4, 5] {
                let store = Arc::new(CapturingStore::default());
                let wallet = wallet_at_revision_on(cached, store.clone()).await;
                let wallet = wallet.identity();
                wallet
                    .apply_landed_update(
                        &identity_id,
                        Some(0),
                        5,
                        added.clone(),
                        &[5],
                        vec![],
                        key_seed,
                    )
                    .await
                    .unwrap();
                let slot_of = |key_id| {
                    let stored = store.stored_key(identity_id, key_id).unwrap();
                    assert_eq!(
                        stored.wallet_id.is_some(),
                        stored.derivation_indices.is_some()
                    );
                    stored
                        .derivation_indices
                        .map(|indices| (indices.identity_index, indices.key_index))
                };
                let case = format!("{key_type}, seed {reader}, cached at {cached}");
                assert_eq!(slot_of(3), expected, "{case}");
                assert_eq!(slot_of(4), None, "derived at another slot: {case}");
                assert_eq!(slot_of(5), None, "named external: {case}");
            }
        }
    }
}

/// The seed is read once for all the keys of an update, and not at all when the wallet holds no
/// index for the identity: it has no slot to check a key against.
#[tokio::test]
async fn should_read_the_seed_once_and_only_for_an_identity_at_an_index() {
    let identity_id = Identifier::default();
    let post_quantum_key = |id: KeyID| -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            key_type: KeyType::ML_DSA_44,
            data: vec![id as u8; KeyType::ML_DSA_44.default_size()].into(),
            ..Default::default()
        }
        .into()
    };
    for (identity_index, reads) in [(Some(0), 1), (None, 0)] {
        let asked = std::sync::atomic::AtomicUsize::new(0);
        let resolve = || -> WalletResult<Zeroizing<[u8; 64]>> {
            asked.fetch_add(1, Ordering::SeqCst);
            Ok(Zeroizing::new([7; 64]))
        };
        let store = Arc::new(CapturingStore::default());
        let wallet = wallet_at_revision_on(4, store.clone()).await;
        wallet
            .identity()
            .apply_landed_update(
                &identity_id,
                identity_index,
                5,
                vec![post_quantum_key(3), post_quantum_key(4)],
                &[],
                vec![],
                Some(&resolve),
            )
            .await
            .unwrap();
        assert_eq!(asked.load(Ordering::SeqCst), reads, "{identity_index:?}");
        for key_id in [3, 4] {
            let stored = store.stored_key(identity_id, key_id).unwrap();
            assert_eq!(stored.derivation_indices, None, "{identity_index:?}");
        }
    }
}

/// An external key id that names no key the update adds, whether the identity holds a key at
/// it or not, is refused before the network is read (the mock SDK answers nothing) or anything
/// is signed.
#[tokio::test]
async fn should_refuse_an_external_key_id_the_update_does_not_add() {
    let identity_id = Identifier::default();
    let wallet = wallet_at_revision(4).await;
    for (external, unknown) in [(&[9][..], 9), (&[1][..], 1), (&[3, 9][..], 9)] {
        let refused = wallet
            .identity()
            .update_identity_with_external_signer(
                &identity_id,
                vec![key_3()],
                external,
                vec![],
                &NeverSigns,
                None,
                None,
            )
            .await
            .expect_err("refused");
        assert_matches!(&refused, PlatformWalletError::InvalidParameter(message)
            if message == &format!("external key id {unknown} names no key this update adds"));
        assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    }
}

#[tokio::test]
async fn should_store_an_slh_dsa_sha2_128s_key_without_a_derivation_breadcrumb() {
    let identity_id = Identifier::default();
    let key_of_type = |id: u32, key_type: KeyType| -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id,
            purpose: Purpose::TRANSFER,
            security_level: SecurityLevel::CRITICAL,
            key_type,
            data: vec![3; key_type.default_size()].into(),
            ..Default::default()
        }
        .into()
    };
    let slh_dsa_key = key_of_type(3, KeyType::SLH_DSA_SHA2_128S);
    let ecdsa_key = key_of_type(4, KeyType::ECDSA_SECP256K1);

    for cached in [4, 5] {
        let store = Arc::new(CapturingStore::default());
        let wallet = wallet_at_revision_on(cached, store.clone()).await;
        let wallet = wallet.identity();
        wallet
            .apply_landed_update(
                &identity_id,
                Some(0),
                5,
                vec![slh_dsa_key.clone(), ecdsa_key.clone()],
                &[],
                vec![],
                None,
            )
            .await
            .unwrap();
        let stored = store.stored_key(identity_id, 3).unwrap();
        assert_eq!(stored.public_key, slh_dsa_key);
        assert_eq!(stored.derivation_indices, None, "cached at {cached}");
        assert!(
            store
                .stored_key(identity_id, 4)
                .unwrap()
                .derivation_indices
                .is_some(),
            "cached at {cached}"
        );

        if cached == 4 {
            wallet
                .apply_landed_update(&identity_id, Some(0), 6, vec![], &[], vec![3], None)
                .await
                .unwrap();
            let stored = store.stored_key(identity_id, 3).unwrap();
            assert!(stored.public_key.disabled_at().is_some());
            assert_eq!(stored.derivation_indices, None);
        }
    }
}

#[test]
fn should_give_an_ecdsa_p384_key_no_derivation_breadcrumb() {
    assert!(!takes_a_derivation_breadcrumb(KeyType::ECDSA_P384));
    assert!(!takes_a_derivation_breadcrumb(
        KeyType::ML_DSA_65_ECDSA_P384
    ));
    assert!(takes_a_derivation_breadcrumb(KeyType::ECDSA_SECP256K1));
}

#[tokio::test]
async fn should_store_an_ml_dsa_65_hash256_key_without_a_derivation_breadcrumb() {
    let identity_id = Identifier::default();
    let key_of_type = |id: u32, key_type: KeyType| -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id,
            purpose: Purpose::TRANSFER,
            security_level: SecurityLevel::CRITICAL,
            key_type,
            data: vec![3; key_type.default_size()].into(),
            ..Default::default()
        }
        .into()
    };
    let hashed_key = key_of_type(3, KeyType::ML_DSA_65_HASH256);
    let ecdsa_key = key_of_type(4, KeyType::ECDSA_SECP256K1);

    for cached in [4, 5] {
        let store = Arc::new(CapturingStore::default());
        let wallet = wallet_at_revision_on(cached, store.clone()).await;
        let wallet = wallet.identity();
        wallet
            .apply_landed_update(
                &identity_id,
                Some(0),
                5,
                vec![hashed_key.clone(), ecdsa_key.clone()],
                &[],
                vec![],
                None,
            )
            .await
            .unwrap();
        let stored = store.stored_key(identity_id, 3).unwrap();
        assert_eq!(stored.public_key, hashed_key);
        assert_eq!(stored.derivation_indices, None, "cached at {cached}");
        assert!(
            store
                .stored_key(identity_id, 4)
                .unwrap()
                .derivation_indices
                .is_some(),
            "cached at {cached}"
        );

        if cached == 4 {
            wallet
                .apply_landed_update(&identity_id, Some(0), 6, vec![], &[], vec![3], None)
                .await
                .unwrap();
            let stored = store.stored_key(identity_id, 3).unwrap();
            assert!(stored.public_key.disabled_at().is_some());
            assert_eq!(stored.derivation_indices, None);
        }
    }
}

#[tokio::test]
async fn should_store_an_ml_kem_key_without_a_derivation_breadcrumb() {
    let identity_id = Identifier::default();
    // `ML_KEM_768_ECDH_P384` is the key a key exchange is written to, which an identity
    // that predates key exchanges adds this way. The wallet opens an exchange at the slot
    // of the key id the exchange names, so it needs no breadcrumb for it either.
    for key_type in [
        KeyType::ML_KEM_768,
        KeyType::ML_KEM_1024,
        KeyType::ML_KEM_768_ECDH_P384,
    ] {
        let ml_kem_key: IdentityPublicKey = IdentityPublicKeyV0 {
            id: 3,
            purpose: Purpose::ENCRYPTION,
            security_level: SecurityLevel::MEDIUM,
            key_type,
            data: vec![3; key_type.default_size()].into(),
            ..Default::default()
        }
        .into();

        for cached in [4, 5] {
            let store = Arc::new(CapturingStore::default());
            let wallet = wallet_at_revision_on(cached, store.clone()).await;
            let wallet = wallet.identity();
            wallet
                .apply_landed_update(
                    &identity_id,
                    Some(0),
                    5,
                    vec![ml_kem_key.clone()],
                    &[],
                    vec![],
                    None,
                )
                .await
                .unwrap();
            let stored = store.stored_key(identity_id, 3).unwrap();
            assert_eq!(stored.public_key, ml_kem_key, "{key_type}");
            assert_eq!(
                stored.derivation_indices, None,
                "{key_type}, cached at {cached}"
            );

            if cached == 4 {
                wallet
                    .apply_landed_update(&identity_id, Some(0), 6, vec![], &[], vec![3], None)
                    .await
                    .unwrap();
                let stored = store.stored_key(identity_id, 3).unwrap();
                assert!(stored.public_key.disabled_at().is_some(), "{key_type}");
                assert_eq!(stored.derivation_indices, None, "{key_type}, disabled");
            }
        }
    }
}

#[test]
fn should_sign_an_update_with_the_enabled_post_quantum_master_key() {
    use crate::test_support::signing::KeyFilter;
    use dpp::identity::v0::IdentityV0;

    let master = |id: u32, key_type: KeyType| -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::MASTER,
            key_type,
            data: vec![id as u8; key_type.default_size()].into(),
            ..Default::default()
        }
        .into()
    };
    let mut disabled_ecdsa = master(0, KeyType::ECDSA_SECP256K1);
    disabled_ecdsa.set_disabled_at(1);
    let identity_of = |keys: Vec<IdentityPublicKey>| -> Identity {
        IdentityV0 {
            id: Identifier::default(),
            public_keys: keys.into_iter().map(|key| (key.id(), key)).collect(),
            balance: 0,
            revision: 1,
        }
        .into()
    };
    let any_key = KeyFilter(|_: &IdentityPublicKey| true);

    let identity = identity_of(vec![disabled_ecdsa, master(5, KeyType::ML_DSA_65)]);
    let chosen = master_signing_key(&identity, &any_key, &StoppedKeyTypes::none())
        .unwrap()
        .map(|key| key.id());
    assert_eq!(chosen, Some(5));

    let identity = identity_of(vec![
        master(0, KeyType::ECDSA_SECP256K1),
        master(5, KeyType::SLH_DSA_SHA2_128S),
    ]);
    let chosen = master_signing_key(&identity, &any_key, &StoppedKeyTypes::none())
        .unwrap()
        .map(|key| key.id());
    assert_eq!(chosen, Some(0));

    let asked = std::sync::atomic::AtomicUsize::new(0);
    let no_key = KeyFilter(|_: &IdentityPublicKey| {
        asked.fetch_add(1, Ordering::Relaxed);
        false
    });
    let error = master_signing_key(&identity, &no_key, &StoppedKeyTypes::none()).unwrap_err();
    assert_eq!(asked.load(Ordering::Relaxed), 2);
    assert!(
        error
            .to_string()
            .contains("Signing key 0 is unavailable to signer"),
        "{error}"
    );
}

#[tokio::test]
async fn should_store_a_key_of_a_type_the_wallet_does_not_derive_without_a_breadcrumb() {
    let identity_id = Identifier::default();
    for key_type in KeyType::all_key_types() {
        let key: IdentityPublicKey = IdentityPublicKeyV0 {
            id: 3,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            key_type,
            data: vec![3; key_type.default_size()].into(),
            ..Default::default()
        }
        .into();
        let store = Arc::new(CapturingStore::default());
        let wallet = wallet_at_revision_on(4, store.clone()).await;
        let wallet = wallet.identity();
        wallet
            .apply_landed_update(&identity_id, Some(0), 5, vec![key], &[], vec![], None)
            .await
            .unwrap();
        let stored = store.stored_key(identity_id, 3).unwrap();
        assert_eq!(
            stored.derivation_indices.is_some(),
            takes_a_derivation_breadcrumb(key_type)
        );
        if matches!(key_type, KeyType::ML_DSA_65 | KeyType::BIP13_SCRIPT_HASH) {
            assert_eq!(stored.derivation_indices, None, "{key_type}");
        }
    }
}

#[tokio::test]
async fn should_store_a_disabled_key_without_the_breadcrumb_of_the_wallet_slot() {
    let identity_id = Identifier::default();
    for cached in [4, 5] {
        let store = Arc::new(CapturingStore::default());
        let wallet = wallet_at_revision_on(cached, store.clone()).await;
        let wallet = wallet.identity();
        if cached == 5 {
            let mut wm = wallet.core.wallet_manager.write().await;
            let managed = wm
                .info_mut(&wallet.core.wallet_id)
                .managed_mut(&identity_id);
            let mut disabled = managed.identity.public_keys()[&1].clone();
            disabled.set_disabled_at(1);
            managed.identity.add_public_key(disabled);
        }
        wallet
            .apply_landed_update(&identity_id, Some(0), 5, vec![], &[], vec![1], None)
            .await
            .unwrap();
        let stored = store.stored_key(identity_id, 1).unwrap();
        assert!(
            stored.public_key.disabled_at().is_some(),
            "cached at {cached}"
        );
        assert_eq!(stored.wallet_id, None, "cached at {cached}");
        assert_eq!(stored.derivation_indices, None, "cached at {cached}");
    }
}

#[tokio::test]
async fn should_store_a_disable_the_cache_already_holds_when_the_confirmation_comes_back() {
    let identity_id = Identifier::default();
    let store = Arc::new(CapturingStore::default());
    let wallet = wallet_at_revision_on(5, store.clone()).await;
    let wallet = wallet.identity();
    {
        let mut wm = wallet.core.wallet_manager.write().await;
        let managed = wm
            .info_mut(&wallet.core.wallet_id)
            .managed_mut(&identity_id);
        let mut key = managed.identity.public_keys()[&1].clone();
        key.set_disabled_at(7);
        managed.identity.add_public_key(key);
    }
    store.take();
    wallet
        .apply_landed_update(&identity_id, Some(0), 5, vec![], &[], vec![1], None)
        .await
        .unwrap();
    let stored = store.stored_key(identity_id, 1).unwrap();
    assert_eq!(stored.public_key.disabled_at(), Some(7));
    assert_eq!(stored.derivation_indices, None);
    let changesets = store.take();
    assert_eq!(changesets.len(), 1);
    assert!(changesets[0].identities.is_some());

    wallet
        .apply_landed_update(&identity_id, Some(0), 5, vec![], &[], vec![9], None)
        .await
        .unwrap();
    let changesets = store.take();
    assert_eq!(changesets.len(), 1);
    assert!(changesets[0].identities.is_some());
}

#[tokio::test]
async fn should_store_a_landed_revision_with_its_keys_in_one_write() {
    let identity_id = Identifier::default();
    let stored_revision = |changesets: &[PlatformWalletChangeSet]| {
        changesets[0]
            .identities
            .as_ref()
            .and_then(|identities| identities.identities.get(&identity_id))
            .map(|entry| entry.revision)
    };
    for (added, disabled) in [(vec![key_3()], vec![1]), (vec![], vec![9])] {
        let store = Arc::new(CapturingStore::default());
        let wallet = wallet_at_revision_on(4, store.clone()).await;
        let wallet = wallet.identity();
        store.take();
        wallet
            .apply_landed_update(
                &identity_id,
                Some(0),
                5,
                added.clone(),
                &[],
                disabled.clone(),
                None,
            )
            .await
            .unwrap();
        let changesets = store.take();
        assert_eq!(
            changesets.len(),
            1,
            "added {added:?}, disabled {disabled:?}"
        );
        assert_eq!(stored_revision(&changesets), Some(5));
        let rows = changesets[0]
            .identity_keys
            .as_ref()
            .map_or(0, |keys| keys.upserts.len());
        assert_eq!(rows, if added.is_empty() { 0 } else { 2 });
        assert_eq!(cached_identity(wallet, &identity_id).await.revision(), 5);
    }

    let store = Arc::new(RecordingPersister::new());
    let wallet = wallet_at_revision_on(4, store.clone()).await;
    store.refuse_stores(Some(PersistenceErrorKind::Fatal));
    let error = wallet
        .identity()
        .apply_landed_update(&identity_id, Some(0), 5, vec![], &[], vec![1], None)
        .await
        .unwrap_err();
    assert_matches!(&error, PlatformWalletError::Persistence(text) if text.contains("do not resubmit"));
}

fn revision_refusal(identity_id: Identifier, current: u64, shape: usize) -> dash_sdk::Error {
    use dpp::consensus::state::identity::invalid_identity_revision_error::InvalidIdentityRevisionError;

    let cause: ConsensusError = InvalidIdentityRevisionError::new(identity_id, current).into();
    match shape {
        0 => dash_sdk::Error::StateTransitionBroadcastError(
            dash_sdk::error::StateTransitionBroadcastError {
                code: 40203,
                message: cause.to_string(),
                cause: Some(cause),
                receipt: None,
                state_around_block: None,
            },
        ),
        _ => dash_sdk::Error::Protocol(ProtocolError::ConsensusError(Box::new(cause))),
    }
}

/// An update Platform refused, as a node took it or in a block a receipt proved, keeps the
/// consensus code and is marked as Platform's refusal. It stays possibly sent: a block's refusal
/// charged its fee.
#[test]
fn should_keep_platform_s_verdict_of_a_refused_update() {
    for shape in [0, 1] {
        let error = identity_update_failure(revision_refusal(Identifier::default(), 5, shape));

        assert_eq!(
            error.consensus_error().map(ErrorWithCode::code),
            Some(40203),
            "shape {shape}: {error:?}"
        );
        assert!(error.is_platform_refusal(), "shape {shape}: {error:?}");
        assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    }
}

/// An outcome nothing settled stays unconfirmed, with no verdict, and any other failure keeps
/// its context as text.
#[test]
fn should_report_no_verdict_of_an_update_nothing_settled() {
    let unconfirmed = identity_update_failure(dash_sdk::Error::StateTransitionResultUnconfirmed(
        Box::new(revision_refusal(Identifier::default(), 5, 0)),
    ));
    assert_matches!(&unconfirmed, PlatformWalletError::Sdk(source)
        if source.is_state_transition_result_unconfirmed());
    assert!(!unconfirmed.is_platform_refusal(), "{unconfirmed:?}");

    let failed = identity_update_failure(dash_sdk::Error::Generic("no node answered".into()));
    assert_matches!(&failed, PlatformWalletError::InvalidIdentityData(message)
        if message == "Failed to broadcast identity update: SDK error: no node answered");
}

#[tokio::test]
async fn should_take_drives_revision_from_an_update_refused_for_its_revision() {
    let identity_id = Identifier::default();
    for shape in [0, 1] {
        let store = Arc::new(CapturingStore::default());
        let wallet = wallet_at_revision_on(6, store.clone()).await;
        let wallet = wallet.identity();
        let before = cached_identity(wallet, &identity_id).await;
        assert_eq!(update_revision(&identity_id, before.revision()).unwrap(), 7);
        store.take();

        wallet
            .take_rejected_revision(&identity_id, 7, &revision_refusal(identity_id, 5, shape))
            .await;
        let identity = cached_identity(wallet, &identity_id).await;
        assert_eq!(identity.revision(), 5, "shape {shape}");
        assert_eq!(identity.public_keys(), before.public_keys());
        let changesets = store.take();
        assert_eq!(changesets.len(), 1);
        let stored = changesets[0]
            .identities
            .as_ref()
            .and_then(|cs| cs.identities.get(&identity_id))
            .unwrap();
        assert_eq!(stored.revision, 5);
        assert_eq!(
            update_revision(&identity_id, identity.revision()).unwrap(),
            6
        );
    }
}

#[tokio::test]
async fn should_keep_the_cached_revision_unless_drive_holds_a_lower_one() {
    let identity_id = Identifier::default();
    let other = Identifier::from([7; 32]);
    for (cached, transition, error) in [
        (5, 6, revision_refusal(identity_id, 5, 0)),
        (5, 6, revision_refusal(identity_id, 9, 1)),
        (7, 6, revision_refusal(identity_id, 5, 0)),
        (6, 6, revision_refusal(identity_id, 3, 1)),
        (5, 6, revision_refusal(other, 2, 0)),
        (5, 6, dash_sdk::Error::Generic("timeout".to_string())),
        (
            6,
            7,
            dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(revision_refusal(
                identity_id,
                5,
                0,
            ))),
        ),
        (
            6,
            7,
            dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(
                dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(revision_refusal(
                    identity_id,
                    5,
                    1,
                ))),
            )),
        ),
    ] {
        let store = Arc::new(CapturingStore::default());
        let wallet = wallet_at_revision_on(cached, store.clone()).await;
        let wallet = wallet.identity();
        let before = cached_identity(wallet, &identity_id).await;
        store.take();
        wallet
            .take_rejected_revision(&identity_id, transition, &error)
            .await;
        assert_eq!(
            cached_identity(wallet, &identity_id).await,
            before,
            "cached at {cached}: {error:?}"
        );
        assert!(store.take().is_empty(), "cached at {cached}: {error:?}");
    }
}

/// A block time the wallet proved for the identity.
const PROVED_TIME: TimestampMillis = 1_800_000_000_000;

/// The secp256k1 generator, a public key Platform's key structure check takes.
fn secp256k1_point() -> Vec<u8> {
    hex::decode("0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798").expect("hex")
}

/// A HIGH `ECDSA_P384` authentication key with these limits: with an expiry, a temporary
/// classical key from protocol version 16, and without one a key that may not be added.
fn limited_key(
    total_budget: Option<Credits>,
    expires_at: Option<TimestampMillis>,
) -> IdentityPublicKey {
    let mut key = key_3();
    key.set_key_type(KeyType::ECDSA_P384);
    key.set_data(
        ecdsa_p384::public_key_from_private_key(&[3; 48])
            .expect("a public key")
            .into(),
    );
    key.with_limits(total_budget, expires_at)
}

/// A HIGH `ECDSA_SECP256K1` authentication key with these limits. Platform still takes one
/// without an expiry below MASTER, so with an expiry it is no temporary key.
fn secp256k1_key(
    total_budget: Option<Credits>,
    expires_at: Option<TimestampMillis>,
) -> IdentityPublicKey {
    let mut key = key_3();
    key.set_data(secp256k1_point().into());
    key.with_limits(total_budget, expires_at)
}

fn hash160_key() -> IdentityPublicKey {
    IdentityPublicKeyV0 {
        id: 3,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::HIGH,
        key_type: KeyType::ECDSA_HASH160,
        data: vec![7; KeyType::ECDSA_HASH160.default_size()].into(),
        ..Default::default()
    }
    .into()
}

/// The most a temporary classical key may carry and the longest it may last, from the latest
/// version's tables.
fn temporary_key_bounds() -> (Credits, TimestampMillis) {
    let limits = &PlatformVersion::latest().system_limits;
    (
        limits.max_temporary_classical_key_budget.unwrap(),
        limits.max_temporary_classical_key_lifetime_ms.unwrap(),
    )
}

fn refused_added(
    key: IdentityPublicKey,
    proved_time: Option<TimestampMillis>,
    platform_version: &PlatformVersion,
) -> WalletResult<()> {
    refuse_added_keys_the_network_refuses(&[key], proved_time, platform_version)
}

fn assert_keys_update_refused<T: std::fmt::Debug>(result: &WalletResult<T>, reason: &str) {
    let error = result.as_ref().expect_err("the added key is refused");
    assert_matches!(
        error,
        PlatformWalletError::IdentityKeysUpdateRefused(message) if message.contains(reason),
        "{error:?}"
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(!error.is_retryable());
}

#[test]
fn should_let_an_update_add_a_temporary_key_within_its_bounds() {
    let (most, longest) = temporary_key_bounds();
    let latest = PlatformVersion::latest();

    refused_added(
        limited_key(Some(most), Some(PROVED_TIME + longest)),
        Some(PROVED_TIME),
        latest,
    )
    .unwrap();
}

#[test]
fn should_refuse_to_add_a_disabled_key() {
    let (most, longest) = temporary_key_bounds();
    let mut key = limited_key(Some(most), Some(PROVED_TIME + longest));
    key.set_disabled_at(1);

    let result = refused_added(key, Some(PROVED_TIME), PlatformVersion::latest());
    assert_keys_update_refused(&result, "is disabled");
}

#[test]
fn should_refuse_to_add_a_key_type_the_network_no_longer_takes() {
    let result = refused_added(hash160_key(), Some(PROVED_TIME), PlatformVersion::latest());
    assert_keys_update_refused(
        &result,
        "classical key type ECDSA_HASH160, which may not be added",
    );

    // An unlimited ECDSA_P384 authentication key above MEDIUM is one too from protocol version
    // 16.
    let result = refused_added(
        limited_key(None, None),
        Some(PROVED_TIME),
        PlatformVersion::latest(),
    );
    assert_keys_update_refused(&result, "which may not be added");
}

/// The network still takes a secp256k1 key while identities move to post-quantum
/// keys: without limits, and with limits beyond the bounds of a temporary key, which it is not.
#[test]
fn should_add_a_secp256k1_key_with_or_without_limits() {
    let (most, longest) = temporary_key_bounds();
    for key in [
        secp256k1_key(None, None),
        secp256k1_key(None, Some(PROVED_TIME + longest + 1)),
        secp256k1_key(Some(most + 1), Some(PROVED_TIME + longest + 1)),
    ] {
        refused_added(key, Some(PROVED_TIME), PlatformVersion::latest()).unwrap();
    }
}

#[test]
fn should_refuse_to_add_a_temporary_key_with_a_budget_beyond_its_bound() {
    let (most, longest) = temporary_key_bounds();
    let latest = PlatformVersion::latest();
    let expires_at = Some(PROVED_TIME + longest);

    let above = refused_added(
        limited_key(Some(most + 1), expires_at),
        Some(PROVED_TIME),
        latest,
    );
    assert_keys_update_refused(&above, "at most 10 DASH, not 10.00000000001 DASH");
    let without = refused_added(limited_key(None, expires_at), Some(PROVED_TIME), latest);
    assert_keys_update_refused(&without, "at most 10 DASH, and it has none");
}

/// The block that takes the update is no earlier than the last one the wallet proved, and the
/// network refuses, for a fee, to add a key whose expiry that block has reached: the usual way
/// there is an expiry given in seconds. With no proved time there is nothing to hold it to.
#[test]
fn should_refuse_to_add_a_key_that_has_expired_by_the_proved_block_time() {
    let (most, _) = temporary_key_bounds();
    let latest = PlatformVersion::latest();

    for expires_at in [PROVED_TIME, PROVED_TIME - 1, PROVED_TIME / 1000] {
        let result = refused_added(
            limited_key(Some(most), Some(expires_at)),
            Some(PROVED_TIME),
            latest,
        );
        assert_keys_update_refused(&result, "already expired");
        assert_keys_update_refused(&result, &{
            let (expires_at, proved_time) = utc_text_pair(expires_at, PROVED_TIME);
            format!("expires at {expires_at}, which is not later than {proved_time}")
        });
    }
    refused_added(
        limited_key(Some(most), Some(PROVED_TIME + 1)),
        Some(PROVED_TIME),
        latest,
    )
    .unwrap();
}

/// The expiry is counted from the last block time the wallet proved, the time source a key
/// limits update uses, and a key with no such time to count from is refused.
#[test]
fn should_refuse_to_add_a_temporary_key_that_expires_later_than_it_may_last() {
    let (most, longest) = temporary_key_bounds();
    let latest = PlatformVersion::latest();
    let too_late = limited_key(Some(most), Some(PROVED_TIME + longest + 1));

    let result = refused_added(too_late.clone(), Some(PROVED_TIME), latest);
    assert_keys_update_refused(&result, "refresh the identity");
    // A later proved block moves the bound with it.
    refused_added(too_late.clone(), Some(PROVED_TIME + 1), latest).unwrap();

    let result = refused_added(too_late, None, latest);
    assert_keys_update_refused(&result, "proved no block time");
}

/// Before protocol version 16 the network holds no key to these rules, and neither does the
/// wallet.
#[test]
fn should_refuse_no_added_key_for_these_rules_before_protocol_version_16() {
    let (most, longest) = temporary_key_bounds();
    let before = PlatformVersion::get(15).expect("protocol version 15");

    for key in [
        secp256k1_key(None, None),
        secp256k1_key(Some(most + 1), Some(PROVED_TIME + 2 * longest)),
        secp256k1_key(None, Some(PROVED_TIME + 2 * longest)),
    ] {
        refused_added(key.clone(), None, before).unwrap_or_else(|e| panic!("{key:?}: {e:?}"));
    }
}

/// Through the update itself: a key the network would refuse ends the update before the
/// signer is asked, and an update that adds no key asks nothing about the network's version.
#[tokio::test]
async fn should_refuse_an_update_adding_a_key_the_network_refuses_before_signing() {
    let identity_id = Identifier::default();
    let wallet = wallet_at_revision(4).await;
    let on_the_network = cached_identity(wallet.identity(), &identity_id).await;
    let mut sdk = dash_sdk::Sdk::clone(&wallet.identity().core.sdk);
    sdk.mock()
        .expect_fetch(identity_id, Some(on_the_network))
        .await
        .expect("the identity read");
    sdk.mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
        .unwrap();

    let refused = wallet
        .identity()
        .update_identity_with_external_signer(
            &identity_id,
            vec![hash160_key()],
            &[],
            vec![],
            &NeverSigns,
            None,
            None,
        )
        .await;

    assert_keys_update_refused(
        &refused,
        &format!(
            "protocol version {}",
            PlatformVersion::latest().protocol_version
        ),
    );
    assert_eq!(
        cached_identity(wallet.identity(), &identity_id)
            .await
            .revision(),
        4
    );
}

#[tokio::test]
async fn should_check_temporary_bounds_before_signing_an_externally_supplied_identity_update() {
    let wallet = wallet_at_revision(0).await;
    let wallet = wallet.identity();
    let identity = cached_identity(wallet, &Identifier::default()).await;
    let sdk = &wallet.core.sdk;
    sdk.mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
        .unwrap();
    sdk.mock_verified_block_time(PROVED_TIME).unwrap();
    let (most, longest) = temporary_key_bounds();
    for expiry in [PROVED_TIME, PROVED_TIME - 1] {
        let key = limited_key(Some(most), Some(expiry));
        let error = wallet
            .update_identity_with_signer(&identity, &0, vec![key], vec![], &NeverSigns, None)
            .await
            .unwrap_err();
        assert!(
            matches!(error.consensus_error(), Some(ConsensusError::StateError(StateError::IdentityPublicKeyAlreadyExpiredError(e)))
            if e.public_key_id() == 3 && e.expires_at() == expiry && e.block_time_ms() == PROVED_TIME),
            "{error:?}"
        );
    }
    let late = limited_key(Some(most), Some(PROVED_TIME + longest + 1));
    let error = wallet
        .update_identity_with_signer(&identity, &0, vec![late], vec![], &NeverSigns, None)
        .await
        .unwrap_err();
    assert!(error.consensus_error().is_some(), "{error:?}");
    assert!(
        error.to_string().contains("key 3") && error.to_string().contains("expiry"),
        "{error:?}"
    );
}
