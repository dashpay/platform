use super::super::signing_key::tests::{wallet_with_signing_keys_on, CapturingStore};
use super::*;
use crate::changeset::{PersistenceErrorKind, PlatformWalletPersistence};
use crate::error::PaymentDelivery;
use crate::test_support::RecordingPersister;
use crate::wallet::persister::NoPlatformPersistence;
use crate::PlatformWallet;
use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::{KeyType, SecurityLevel};
use std::sync::atomic::Ordering;
use std::sync::Arc;

async fn cached_identity(wallet: &IdentityWallet, identity_id: &Identifier) -> Identity {
    let wm = wallet.wallet_manager.read().await;
    wm.get_wallet_info(&wallet.wallet_id)
        .unwrap()
        .identity_manager
        .identity(identity_id)
        .unwrap()
        .identity
        .clone()
}

/// A wallet whose cached identity is at `revision` and also holds a
/// signable MASTER key (id 0).
async fn wallet_at_revision(revision: u64) -> Arc<PlatformWallet> {
    wallet_at_revision_on(revision, Arc::new(NoPlatformPersistence)).await
}

/// [`wallet_at_revision`] over a given store.
async fn wallet_at_revision_on<P: PlatformWalletPersistence + 'static>(
    revision: u64,
    persistence: Arc<P>,
) -> Arc<PlatformWallet> {
    let wallet = wallet_with_signing_keys_on(
        dash_sdk::SdkBuilder::new_mock().build().unwrap(),
        persistence,
    )
    .await;
    {
        let identity_wallet = wallet.identity();
        let mut wm = identity_wallet.wallet_manager.write().await;
        let managed = wm
            .get_wallet_info_mut(&identity_wallet.wallet_id)
            .unwrap()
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
    let mut sdk = dash_sdk::Sdk::clone(&wallet.identity().sdk);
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
            vec![],
            &NeverSigns,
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
            vec![],
            &NeverSigns,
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
            vec![],
            &NeverSigns,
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

/// The key the landed-update tests add.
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

#[tokio::test]
async fn should_take_a_landed_update_only_into_a_cache_behind_it() {
    let identity_id = Identifier::default();
    let added = key_3();
    // A transition at 5 landed and the cache is still at 4: it takes
    // the revision and the payload.
    let wallet = wallet_at_revision(4).await;
    let wallet = wallet.identity();
    wallet
        .apply_landed_update(&identity_id, Some(0), 5, vec![added.clone()], vec![])
        .await
        .unwrap();
    let identity = cached_identity(wallet, &identity_id).await;
    assert_eq!(identity.revision(), 5);
    assert_eq!(identity.public_keys().get(&3), Some(&added));

    let wallet = wallet_at_revision(4).await;
    let wallet = wallet.identity();
    wallet
        .apply_landed_update(&identity_id, Some(0), 5, vec![], vec![1])
        .await
        .unwrap();
    let identity = cached_identity(wallet, &identity_id).await;
    assert_eq!(identity.revision(), 5);
    assert!(identity.public_keys()[&1].disabled_at().is_some());

    // A cache refreshed to 5 or past it already holds the update and
    // what came after, and is left as it is: one past the chain would
    // get the next update refused.
    for cached in [5, 6] {
        let wallet = wallet_at_revision(cached).await;
        let wallet = wallet.identity();
        {
            let mut wm = wallet.wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet.wallet_id)
                .unwrap()
                .identity_manager
                .managed_identity_mut(&identity_id)
                .unwrap()
                .identity
                .add_public_key(added.clone());
        }
        let before = cached_identity(wallet, &identity_id).await;
        wallet
            .apply_landed_update(&identity_id, Some(0), 5, vec![added.clone()], vec![1])
            .await
            .unwrap();
        assert_eq!(
            cached_identity(wallet, &identity_id).await,
            before,
            "cached at {cached}"
        );
    }
}

/// An update at 5 added key 3, a later one at 6 disabled it, and the
/// cache was refreshed to 6 before the confirmation of 5 came back: key
/// 3 stays disabled, and is stored that way with the breadcrumb the
/// update gives it (a refresh stores its rows without one). A cache at
/// the transition that lacks the added key takes the update's copy.
#[tokio::test]
async fn should_store_an_added_key_with_its_breadcrumb_when_the_cache_is_ahead() {
    let identity_id = Identifier::default();
    let store = Arc::new(CapturingStore::default());
    let wallet = wallet_at_revision_on(6, store.clone()).await;
    let wallet = wallet.identity();
    let mut disabled = key_3();
    disabled.set_disabled_at(1);
    {
        let mut wm = wallet.wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet.wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity_mut(&identity_id)
            .unwrap()
            .identity
            .add_public_key(disabled.clone());
    }
    wallet
        .apply_landed_update(&identity_id, Some(0), 5, vec![key_3()], vec![])
        .await
        .unwrap();
    let identity = cached_identity(wallet, &identity_id).await;
    assert_eq!(identity.revision(), 6);
    assert_eq!(identity.public_keys()[&3], disabled);
    let stored = store.stored_key(identity_id, 3).expect("key 3 stored");
    assert_eq!(stored.public_key, disabled);
    assert_eq!(stored.wallet_id, Some(wallet.wallet_id));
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
        .apply_landed_update(&identity_id, Some(0), 5, vec![key_3()], vec![])
        .await
        .unwrap();
    let identity = cached_identity(wallet, &identity_id).await;
    assert_eq!(identity.revision(), 5);
    assert_eq!(identity.public_keys().get(&3), Some(&key_3()));
    let stored = store.stored_key(identity_id, 3).expect("key 3 stored");
    assert!(stored.derivation_indices.is_some());
}

/// An SLH_DSA_SHA2_128S key an update added may have come from outside the
/// wallet, and nothing here checks its bytes against the key the wallet
/// derives at the slot, so it is stored without a derivation breadcrumb,
/// and again when a later update disables it. A post-quantum key gets its
/// breadcrumb only where Rust derived it and compared it (discovery and
/// loading). With an unchecked slot, a host would report the key as one it
/// can sign with and select it over a key that can. An ECDSA key added in
/// the same update keeps its slot.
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

    // The cache is behind the update (4), and already at it (5).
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
                vec![],
            )
            .await
            .unwrap();
        let stored = store.stored_key(identity_id, 3).expect("key 3 stored");
        assert_eq!(stored.public_key, slh_dsa_key);
        assert_eq!(stored.derivation_indices, None, "cached at {cached}");
        assert!(
            store
                .stored_key(identity_id, 4)
                .expect("key 4 stored")
                .derivation_indices
                .is_some(),
            "cached at {cached}"
        );

        // A later update disables the key: still no breadcrumb.
        if cached == 4 {
            wallet
                .apply_landed_update(&identity_id, Some(0), 6, vec![], vec![3])
                .await
                .unwrap();
            let stored = store.stored_key(identity_id, 3).expect("key 3 stored");
            assert!(stored.public_key.disabled_at().is_some());
            assert_eq!(stored.derivation_indices, None, "disabled");
        }
    }
}

/// The wallet derives an ECDSA_P384 key in the P-384 tree and an ML_DSA_65_ECDSA_P384 key in
/// the hardened tree, not on the ECDSA identity path, the only one an added key takes its
/// slot's breadcrumb on by its type alone. So one an update added is stored without a
/// derivation breadcrumb, while an ECDSA_SECP256K1 key keeps its slot.
#[test]
fn should_give_an_ecdsa_p384_key_no_derivation_breadcrumb() {
    assert!(!takes_a_derivation_breadcrumb(KeyType::ECDSA_P384));
    assert!(!takes_a_derivation_breadcrumb(
        KeyType::ML_DSA_65_ECDSA_P384
    ));
    assert!(takes_a_derivation_breadcrumb(KeyType::ECDSA_SECP256K1));
}

/// An ML_DSA_65_HASH256 key an update added is not checked against the key
/// the wallet derives at the slot either, so it is stored without a
/// derivation breadcrumb, and again when a later update disables it.
/// Discovery and loading give it one once they have derived it and
/// compared it. An ECDSA key added in the same update keeps its slot.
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

    // The cache is behind the update (4), and already at it (5).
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
                vec![],
            )
            .await
            .unwrap();
        let stored = store.stored_key(identity_id, 3).expect("key 3 stored");
        assert_eq!(stored.public_key, hashed_key);
        assert_eq!(stored.derivation_indices, None, "cached at {cached}");
        assert!(
            store
                .stored_key(identity_id, 4)
                .expect("key 4 stored")
                .derivation_indices
                .is_some(),
            "cached at {cached}"
        );

        // A later update disables the key: still no breadcrumb.
        if cached == 4 {
            wallet
                .apply_landed_update(&identity_id, Some(0), 6, vec![], vec![3])
                .await
                .unwrap();
            let stored = store.stored_key(identity_id, 3).expect("key 3 stored");
            assert!(stored.public_key.disabled_at().is_some());
            assert_eq!(stored.derivation_indices, None, "disabled");
        }
    }
}

/// The wallet derives an ML-KEM key in the hardened tree, and nothing here
/// checks an added key's bytes against the key it derives at the slot, so
/// one an update added is stored without a derivation breadcrumb, whether
/// the cache is behind the update or already holds it, and again when a
/// later update disables it. A host that re-derives a breadcrumb on the
/// ECDSA identity path would otherwise keep that slot's ECDSA key under
/// the ML-KEM key's name.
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

        // The cache is behind the update (4), and already at it (5).
        for cached in [4, 5] {
            let store = Arc::new(CapturingStore::default());
            let wallet = wallet_at_revision_on(cached, store.clone()).await;
            let wallet = wallet.identity();
            wallet
                .apply_landed_update(&identity_id, Some(0), 5, vec![ml_kem_key.clone()], vec![])
                .await
                .unwrap();
            let stored = store.stored_key(identity_id, 3).expect("key 3 stored");
            assert_eq!(stored.public_key, ml_kem_key, "{key_type}");
            assert_eq!(
                stored.derivation_indices, None,
                "{key_type}, cached at {cached}"
            );

            // A later update disables the key: still no breadcrumb.
            if cached == 4 {
                wallet
                    .apply_landed_update(&identity_id, Some(0), 6, vec![], vec![3])
                    .await
                    .unwrap();
                let stored = store.stored_key(identity_id, 3).expect("key 3 stored");
                assert!(stored.public_key.disabled_at().is_some(), "{key_type}");
                assert_eq!(stored.derivation_indices, None, "{key_type}, disabled");
            }
        }
    }
}

/// An identity that replaced its ECDSA master key with an ML_DSA_65 one, disabling the
/// old key, signs its next update with the new key, though the signer still holds the old
/// one; with the old key enabled and both signable, the first in key id order is taken.
#[test]
fn should_sign_an_update_with_the_enabled_post_quantum_master_key() {
    use super::super::signing_key::tests::KeyFilter;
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

    // A signer that can sign with no eligible key is asked once per key, and the answer is
    // the signer-unavailable error for the first of them.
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

/// An added key takes its wallet slot's breadcrumb by its type alone only on the BIP32
/// identity path (`takes_a_derivation_breadcrumb`). A post-quantum key, which the wallet
/// derives in the hardened tree, takes one only where Rust derived and compared it
/// (discovery and loading), not here, and a key of a type the wallet does not derive (a
/// script hash key) takes none.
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
            .apply_landed_update(&identity_id, Some(0), 5, vec![key], vec![])
            .await
            .unwrap();
        let stored = store.stored_key(identity_id, 3).expect("key 3 stored");
        assert_eq!(
            stored.derivation_indices.is_some(),
            takes_a_derivation_breadcrumb(key_type),
            "{key_type}"
        );
        if matches!(key_type, KeyType::ML_DSA_65 | KeyType::BIP13_SCRIPT_HASH) {
            assert_eq!(stored.derivation_indices, None, "{key_type}");
        }
    }
}

/// A disabled key is stored without the breadcrumb of the identity's
/// wallet slot, whether the cache is behind the update or already at
/// it: the wallet keeps no record of which keys it derived, and a key
/// another client added would otherwise get the coordinates of a key it
/// is not, which a host derives and keeps under its name. The
/// persisters keep the breadcrumb a derived key's row already holds.
#[tokio::test]
async fn should_store_a_disabled_key_without_the_breadcrumb_of_the_wallet_slot() {
    let identity_id = Identifier::default();
    for cached in [4, 5] {
        let store = Arc::new(CapturingStore::default());
        let wallet = wallet_at_revision_on(cached, store.clone()).await;
        let wallet = wallet.identity();
        if cached == 5 {
            let mut wm = wallet.wallet_manager.write().await;
            let managed = wm
                .get_wallet_info_mut(&wallet.wallet_id)
                .unwrap()
                .identity_manager
                .managed_identity_mut(&identity_id)
                .unwrap();
            let mut disabled = managed.identity.public_keys()[&1].clone();
            disabled.set_disabled_at(1);
            managed.identity.add_public_key(disabled);
        }
        wallet
            .apply_landed_update(&identity_id, Some(0), 5, vec![], vec![1])
            .await
            .unwrap();
        let stored = store.stored_key(identity_id, 1).expect("key 1 stored");
        assert!(
            stored.public_key.disabled_at().is_some(),
            "cached at {cached}"
        );
        assert_eq!(stored.wallet_id, None, "cached at {cached}");
        assert_eq!(stored.derivation_indices, None, "cached at {cached}");
    }
}

/// A disable-only update at 5 whose confirmation finds the cache already
/// at 5 with the disable (a concurrent fetch's fold whose store failed):
/// the disabled key and the scalar snapshot are stored now, so a restart
/// does not bring the key back active. With no key matched, the snapshot
/// is still stored.
#[tokio::test]
async fn should_store_a_disable_the_cache_already_holds_when_the_confirmation_comes_back() {
    let identity_id = Identifier::default();
    let store = Arc::new(CapturingStore::default());
    let wallet = wallet_at_revision_on(5, store.clone()).await;
    let wallet = wallet.identity();
    {
        let mut wm = wallet.wallet_manager.write().await;
        let managed = wm
            .get_wallet_info_mut(&wallet.wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity_mut(&identity_id)
            .unwrap();
        let mut key = managed.identity.public_keys()[&1].clone();
        key.set_disabled_at(7);
        managed.identity.add_public_key(key);
    }
    store.take();
    wallet
        .apply_landed_update(&identity_id, Some(0), 5, vec![], vec![1])
        .await
        .unwrap();
    let stored = store.stored_key(identity_id, 1).expect("key 1 stored");
    assert_eq!(stored.public_key.disabled_at(), Some(7), "the cache's copy");
    assert_eq!(stored.derivation_indices, None);
    let changesets = store.take();
    assert_eq!(changesets.len(), 1);
    assert!(
        changesets[0].identities.is_some(),
        "with the scalar snapshot"
    );

    wallet
        .apply_landed_update(&identity_id, Some(0), 5, vec![], vec![9])
        .await
        .unwrap();
    let changesets = store.take();
    assert_eq!(changesets.len(), 1, "the snapshot alone");
    assert!(changesets[0].identities.is_some());
}

/// A cache at 4 behind an update that landed at 5 stores the landed
/// revision with the update's keys as one write: an added key with a
/// disable, and a disable of a key the cache lacks, which stores the
/// snapshot alone. A failed store is returned.
#[tokio::test]
async fn should_store_a_landed_revision_with_its_keys_in_one_write() {
    let identity_id = Identifier::default();
    let stored_revision = |changesets: &[crate::changeset::PlatformWalletChangeSet]| {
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
            .apply_landed_update(&identity_id, Some(0), 5, added.clone(), disabled.clone())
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
        .apply_landed_update(&identity_id, Some(0), 5, vec![], vec![1])
        .await
        .unwrap_err();
    assert!(
        matches!(&error, PlatformWalletError::Persistence(text) if text.contains("do not resubmit")),
        "{error:?}"
    );
}

/// Drive's refusal of an update for an identity it holds at `current`,
/// in the shape `shape` picks: the wait-stream envelope Drive answers
/// with, or a bare consensus error, matched as well.
fn revision_refusal(identity_id: Identifier, current: u64, shape: usize) -> dash_sdk::Error {
    use dpp::consensus::state::identity::invalid_identity_revision_error::InvalidIdentityRevisionError;
    use dpp::consensus::ConsensusError;

    let cause: ConsensusError = InvalidIdentityRevisionError::new(identity_id, current).into();
    match shape {
        0 => dash_sdk::Error::StateTransitionBroadcastError(
            dash_sdk::error::StateTransitionBroadcastError {
                code: 40203,
                message: cause.to_string(),
                cause: Some(cause),
            },
        ),
        _ => dash_sdk::Error::Protocol(ProtocolError::ConsensusError(Box::new(cause))),
    }
}

/// A cache one past the chain (6 over Drive's 5, which a build before
/// this one could leave) is refused on every update, and no fetch heals
/// it: each comes back older. Drive's refusal carries 5, the cache takes
/// it and stores it with the scalar snapshot, keys untouched, so the
/// next update is built at 6.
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
            .expect("the scalar snapshot");
        assert_eq!(stored.revision, 5);
        assert_eq!(
            update_revision(&identity_id, identity.revision()).unwrap(),
            6
        );
    }
}

/// The cache is left alone when the refusal does not show it ahead of
/// Drive: Drive at the cache's revision or above it (raising the cache
/// would take no keys, and a lying node could lock it ahead), a cache
/// that moved after the refused transition was built (a later update
/// landed, or a fetch took a newer identity), a refusal for another
/// identity, or another error.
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
