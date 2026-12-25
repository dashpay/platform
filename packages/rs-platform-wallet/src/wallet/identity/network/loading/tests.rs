use super::super::{
    identity_handle::{
        derive_ecdsa_identity_auth_keypair_from_master, derive_identity_key_from_seed,
    },
    master_key_lookup::{
        test_support as lookup_support,
        test_support::{expect_index_lookups, expect_one_index_lookup},
    },
};
use crate::test_support::signing::CapturingStore;
use crate::wallet::identity::network::IdentityDiscoveryOptions;
use crate::{
    changeset::IdentityKeyDerivationIndices, events::EventHandler, test_support::prelude::*,
};
use dash_sdk::platform::identity_keys::NEW_IDENTITY_MASTER_KEY_TYPE;
use dpp::identity::accessors::IdentitySettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
use dpp::identity::KeyID;
use key_wallet::bip32::ExtendedPrivKey;

const SEED: [u8; 64] = [7; 64];
const NETWORK: Network = Network::Testnet;

struct Events;
impl EventHandler for Events {}
impl PlatformEventHandler for Events {}

async fn restored_wallet(sdk: dash_sdk::Sdk) -> (Arc<PlatformWallet>, Arc<CapturingStore>) {
    lookup_support::restored_wallet(sdk, &SEED, NETWORK).await
}

fn post_quantum_identity(identity_index: u32, id: u8) -> Identity {
    lookup_support::post_quantum_identity(&SEED, NETWORK, identity_index, id)
}

fn bip32_identity(identity_index: u32, id: u8) -> Identity {
    lookup_support::bip32_identity(&SEED, NETWORK, identity_index, id)
}

#[tokio::test]
async fn should_load_an_identity_registered_with_post_quantum_keys_by_index() {
    let on_chain = post_quantum_identity(0, 0x65);
    let mut sdk = dash_sdk::Sdk::new_mock();
    expect_index_lookups(
        &mut sdk,
        &SEED,
        NETWORK,
        0,
        &[(NEW_IDENTITY_MASTER_KEY_TYPE, on_chain.clone())],
    )
    .await;
    let (wallet, store) = restored_wallet(sdk).await;

    let loaded = wallet
        .identity()
        .load_identity_by_index_from_seed(0, &SEED)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(loaded.id(), on_chain.id());

    let stored = store.take();
    let upserts = &stored
        .iter()
        .find_map(|changeset| changeset.identity_keys.as_ref())
        .unwrap()
        .upserts;
    assert_eq!(upserts.len(), on_chain.public_keys().len());
    for (&key_id, key) in on_chain.public_keys() {
        let row = &upserts[&(on_chain.id(), key_id)];
        assert_eq!(row.public_key.key_type(), key.key_type());
        assert_eq!(
            row.derivation_indices,
            Some(IdentityKeyDerivationIndices {
                identity_index: 0,
                key_index: key_id,
            })
        );
    }
}

#[tokio::test]
async fn should_still_load_an_identity_registered_with_a_secp256k1_master_key() {
    let on_chain = bip32_identity(1, 0x01);
    let mut sdk = dash_sdk::Sdk::new_mock();
    expect_index_lookups(
        &mut sdk,
        &SEED,
        NETWORK,
        1,
        &[(KeyType::ECDSA_SECP256K1, on_chain.clone())],
    )
    .await;
    let (wallet, _) = restored_wallet(sdk).await;

    let loaded = wallet
        .identity()
        .load_identity_by_index_from_seed(1, &SEED)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(loaded.id(), on_chain.id());
}

#[tokio::test]
async fn should_report_an_empty_index_only_when_every_lookup_found_no_identity() {
    let mut sdk = dash_sdk::Sdk::new_mock();
    expect_index_lookups(&mut sdk, &SEED, NETWORK, 0, &[]).await;
    expect_one_index_lookup(&mut sdk, &SEED, NETWORK, 1, KeyType::ECDSA_SECP256K1, None).await;
    let (wallet, _) = restored_wallet(sdk).await;

    assert!(wallet
        .identity()
        .load_identity_by_index_from_seed(0, &SEED)
        .await
        .unwrap()
        .is_none());
    let unanswered = wallet
        .identity()
        .load_identity_by_index_from_seed(1, &SEED)
        .await;
    assert_matches!(unanswered, Err(PlatformWalletError::InvalidIdentityData(_)));
}

#[tokio::test]
async fn should_keep_the_identity_a_wallet_holds_at_an_index() {
    let post_quantum = post_quantum_identity(0, 0x65);
    let bip32 = bip32_identity(0, 0x01);

    let mut sdk = dash_sdk::Sdk::new_mock();
    expect_index_lookups(
        &mut sdk,
        &SEED,
        NETWORK,
        0,
        &[
            (NEW_IDENTITY_MASTER_KEY_TYPE, post_quantum.clone()),
            (KeyType::ECDSA_SECP256K1, bip32.clone()),
        ],
    )
    .await;
    let (wallet, _) = restored_wallet(sdk).await;
    {
        let mut wm = wallet.identity().core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet.wallet_id());
        info.identity_manager
            .add_identity_unstored(bip32.clone(), 0, wallet.wallet_id())
            .unwrap();
    }
    let loaded = wallet
        .identity()
        .load_identity_by_index_from_seed(0, &SEED)
        .await
        .unwrap();
    assert_eq!(loaded.map(|identity| identity.id()), Some(bip32.id()));
    {
        let wm = wallet.identity().core.wallet_manager.read().await;
        let info = wm.info(&wallet.wallet_id());
        assert!(info.identity_manager.identity(&post_quantum.id()).is_none());
        assert_eq!(
            info.identity_manager
                .identity_id_at_index(&wallet.wallet_id(), 0),
            Some(bip32.id())
        );
    }

    let mut sdk = dash_sdk::Sdk::new_mock();
    expect_index_lookups(
        &mut sdk,
        &SEED,
        NETWORK,
        0,
        &[
            (NEW_IDENTITY_MASTER_KEY_TYPE, post_quantum.clone()),
            (KeyType::ECDSA_SECP256K1, bip32.clone()),
        ],
    )
    .await;
    let (fresh, _) = restored_wallet(sdk).await;
    let loaded = fresh
        .identity()
        .load_identity_by_index_from_seed(0, &SEED)
        .await
        .unwrap();
    assert_eq!(
        loaded.map(|identity| identity.id()),
        Some(post_quantum.id())
    );
}

#[tokio::test]
async fn should_load_an_identity_found_though_other_lookups_went_unanswered() {
    let bip32 = bip32_identity(0, 0x01);
    let mut sdk = dash_sdk::Sdk::new_mock();
    expect_one_index_lookup(
        &mut sdk,
        &SEED,
        NETWORK,
        0,
        KeyType::ECDSA_SECP256K1,
        Some(bip32.clone()),
    )
    .await;
    let (wallet, _) = restored_wallet(sdk).await;

    let loaded = wallet
        .identity()
        .load_identity_by_index_from_seed(0, &SEED)
        .await
        .unwrap();
    assert_eq!(loaded.map(|identity| identity.id()), Some(bip32.id()));
    let wm = wallet.identity().core.wallet_manager.read().await;
    let info = wm.info(&wallet.wallet_id());
    assert_eq!(
        info.identity_manager
            .identity_id_at_index(&wallet.wallet_id(), 0),
        Some(bip32.id())
    );
}

#[tokio::test]
async fn should_not_load_another_identity_over_the_one_held_at_an_index() {
    let post_quantum = post_quantum_identity(0, 0x65);
    let bip32 = bip32_identity(0, 0x01);
    let mut sdk = dash_sdk::Sdk::new_mock();
    expect_index_lookups(
        &mut sdk,
        &SEED,
        NETWORK,
        0,
        &[(NEW_IDENTITY_MASTER_KEY_TYPE, post_quantum.clone())],
    )
    .await;
    let (wallet, _) = restored_wallet(sdk).await;
    {
        let mut wm = wallet.identity().core.wallet_manager.write().await;
        let info = wm.info_mut(&wallet.wallet_id());
        info.identity_manager
            .add_identity_unstored(bip32.clone(), 0, wallet.wallet_id())
            .unwrap();
    }

    let result = wallet
        .identity()
        .load_identity_by_index_from_seed(0, &SEED)
        .await;
    assert_matches!(result, Err(PlatformWalletError::InvalidIdentityData(_)));
    let wm = wallet.identity().core.wallet_manager.read().await;
    let info = wm.info(&wallet.wallet_id());
    assert_eq!(
        info.identity_manager
            .identity_id_at_index(&wallet.wallet_id(), 0),
        Some(bip32.id())
    );
    assert!(info.identity_manager.identity(&post_quantum.id()).is_none());
}

#[tokio::test]
async fn should_store_a_newly_loaded_identity_with_its_keys_in_one_changeset() {
    let network = NETWORK;
    let master = ExtendedPrivKey::new_master(network, &SEED).unwrap();
    let identity_id = Identifier::from([0x5A; 32]);
    let levels = [
        SecurityLevel::MASTER,
        SecurityLevel::HIGH,
        SecurityLevel::CRITICAL,
    ];
    let mut public_keys: BTreeMap<_, IdentityPublicKey> = (0u32..)
        .zip(levels)
        .map(|(key_id, security_level)| {
            let derived =
                derive_ecdsa_identity_auth_keypair_from_master(&master, network, 0, key_id)
                    .unwrap();
            let key: IdentityPublicKey = IdentityPublicKeyV0 {
                id: key_id,
                purpose: Purpose::AUTHENTICATION,
                security_level,
                contract_bounds: None,
                key_type: KeyType::ECDSA_SECP256K1,
                read_only: false,
                data: BinaryData::new(derived.public_key.to_vec()),
                disabled_at: None,
            }
            .into();
            (key_id, key)
        })
        .collect();
    for (key_id, key_type, slot) in [
        (3, KeyType::ML_DSA_65, 3),
        (4, KeyType::SLH_DSA_SHA2_128S, 9),
    ] {
        let derived = derive_identity_key_from_seed(&SEED, network, key_type, 0, slot).unwrap();
        let key: IdentityPublicKey = IdentityPublicKeyV0 {
            id: key_id,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type,
            read_only: false,
            data: BinaryData::new(derived.public_key_data),
            disabled_at: None,
        }
        .into();
        public_keys.insert(key_id, key);
    }
    let on_chain = Identity::V0(IdentityV0 {
        id: identity_id,
        public_keys,
        balance: 1_000_000,
        revision: 1,
    });

    let mut sdk = dash_sdk::Sdk::new_mock();
    expect_index_lookups(
        &mut sdk,
        &SEED,
        network,
        0,
        &[(KeyType::ECDSA_SECP256K1, on_chain)],
    )
    .await;
    let (wallet, store) = restored_wallet(sdk).await;
    let wallet_id = wallet.wallet_id();

    wallet
        .identity()
        .load_identity_by_index_from_seed(0, &SEED)
        .await
        .unwrap()
        .unwrap();

    let stored = store.take();
    let identity_changesets: Vec<_> = stored
        .iter()
        .filter(|changeset| changeset.identities.is_some() || changeset.identity_keys.is_some())
        .collect();
    assert_eq!(identity_changesets.len(), 1);
    let changeset = identity_changesets[0];
    assert!(changeset
        .identities
        .as_ref()
        .is_some_and(|identities| identities.identities.contains_key(&identity_id)));
    let upserts = &changeset.identity_keys.as_ref().unwrap().upserts;
    assert_eq!(upserts.len(), 5);
    assert_eq!(upserts[&(identity_id, 4)].derivation_indices, None);
    for key_id in 0..4 {
        let row = &upserts[&(identity_id, key_id)];
        assert_eq!(row.wallet_id, Some(wallet_id));
        assert_eq!(
            row.derivation_indices,
            Some(IdentityKeyDerivationIndices {
                identity_index: 0,
                key_index: key_id,
            })
        );
    }

    // Loaded again, the identity it holds has its coordinates written again: what heals a row
    // that was stored without them.
    wallet
        .identity()
        .load_identity_by_index_from_seed(0, &SEED)
        .await
        .unwrap()
        .unwrap();
    let relinked = store.stored_key(identity_id, 3).unwrap();
    assert_eq!(relinked.wallet_id, Some(wallet_id));
    assert!(relinked.derivation_indices.is_some());
}

#[tokio::test]
async fn should_refuse_a_load_through_a_handle_whose_wallet_was_recreated() {
    let network = NETWORK;
    let mut sdk = dash_sdk::Sdk::new_mock();
    expect_index_lookups(&mut sdk, &SEED, network, 0, &[]).await;
    let manager = PlatformWalletManager::new(
        Arc::new(sdk),
        Arc::new(CapturingStore::default()),
        Arc::new(Events),
    );
    let create = || {
        manager.create_wallet_from_seed_bytes(
            network,
            &SEED,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
    };
    let stale = create().await.unwrap().identity().clone();
    let wallet_id = stale.core.wallet_id;
    manager.remove_wallet(&wallet_id).await.unwrap();
    let replacement = create().await.unwrap();
    assert_eq!(replacement.wallet_id(), wallet_id);

    let result = stale.load_identity_by_index_from_seed(0, &SEED).await;

    assert_matches!(result, Err(PlatformWalletError::WalletNotFound(_)));
}

/// The wallet watched the identity before it was shown to be its own.
#[tokio::test]
async fn should_take_an_observed_identity_into_the_slot_a_load_or_a_scan_finds_it_at() {
    for scan in [false, true] {
        let on_chain = bip32_identity(0, 0x01);
        let mut sdk = dash_sdk::Sdk::new_mock();
        expect_index_lookups(
            &mut sdk,
            &SEED,
            NETWORK,
            0,
            &[(KeyType::ECDSA_SECP256K1, on_chain.clone())],
        )
        .await;
        expect_index_lookups(&mut sdk, &SEED, NETWORK, 1, &[]).await;
        let (wallet, store) = restored_wallet(sdk).await;
        let wallet_id = wallet.wallet_id();
        let identity = wallet.identity();
        // Observed after an update that the node answering now does not have yet.
        let mut observed = on_chain.clone();
        let mut added = on_chain.public_keys().values().next().unwrap().clone();
        added.set_id(9);
        observed.add_public_key(added);
        observed.set_revision(on_chain.revision() + 1);
        {
            let mut wm = identity.core.wallet_manager.write().await;
            wm.info_mut(&wallet_id)
                .identity_manager
                .add_out_of_wallet_identity(observed.clone(), &identity.persister)
                .unwrap();
        }

        if scan {
            let discovered = identity
                .discover_from_seed(
                    IdentityDiscoveryOptions {
                        start_index: Some(0),
                        gap_limit: 1,
                    },
                    &SEED,
                )
                .await
                .unwrap();
            assert_eq!(discovered.len(), 1);
        } else {
            identity
                .load_identity_by_index_from_seed(0, &SEED)
                .await
                .unwrap()
                .unwrap();
        }

        let wm = identity.core.wallet_manager.read().await;
        let manager = &wm.info(&wallet_id).identity_manager;
        assert_eq!(manager.identity_index(&on_chain.id()), Some(0));
        assert_eq!(manager.identity_count(), 1);
        // An observed identity is stored without its keys, so the key only the wallet knows of has
        // to be stored now, beside the newer revision.
        let stored = store.take();
        let key_ids: BTreeSet<KeyID> = stored
            .iter()
            .filter_map(|changes| changes.identity_keys.as_ref())
            .flat_map(|keys| keys.upserts.keys().map(|(_, key_id)| *key_id))
            .collect();
        assert_eq!(key_ids, observed.public_keys().keys().copied().collect());
    }
}
