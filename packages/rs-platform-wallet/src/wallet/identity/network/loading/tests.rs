use super::super::{
    identity_handle::{
        derive_ecdsa_identity_auth_keypair_from_master, derive_identity_key_from_seed,
    },
    master_key_lookup::{
        test_support as lookup_support,
        test_support::{
            expect_hash160_holders_at_index, expect_index_lookups, expect_one_index_lookup,
            too_many_hash160_holders,
        },
    },
};
use super::{FoldStoreFailure, IdentityKeySeedResolver};
use crate::test_support::scenario::WalletScenario;
use crate::test_support::signing::CapturingStore;
use crate::wallet::identity::network::IdentityDiscoveryOptions;
use crate::{
    changeset::{IdentityKeyDerivationIndices, PersistenceErrorKind},
    events::EventHandler,
    test_support::{prelude::*, RecordingPersister},
    WalletResult,
};
use dash_sdk::platform::identity_keys::NEW_IDENTITY_MASTER_KEY_TYPE;
use dash_sdk::query_types::{IdentityContractNonceFetcher, IdentityNonceFetcher};
use dpp::identity::accessors::IdentitySettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
use dpp::identity::KeyID;
use key_wallet::bip32::ExtendedPrivKey;
use zeroize::Zeroizing;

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
    assert!(stored
        .iter()
        .flat_map(|changeset| &changeset.account_registrations)
        .any(|entry| {
            entry.account_type
                == AccountType::IdentityTopUp {
                    registration_index: ChildIndex::ZERO,
                }
        }));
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

/// The scan's position in memory runs ahead of the stored one until an advance is stored, so the
/// stored one is no reason to leave a rewind out. Each account must bring its own: the second
/// identity is found after the scan the first one started has finished.
#[tokio::test]
async fn should_store_the_rewound_scan_with_every_top_up_account() {
    let mut sdk = dash_sdk::Sdk::new_mock();
    for (index, id) in [(0, 0x65), (1, 0x66)] {
        expect_index_lookups(
            &mut sdk,
            &SEED,
            NETWORK,
            index,
            &[(
                NEW_IDENTITY_MASTER_KEY_TYPE,
                post_quantum_identity(index, id),
            )],
        )
        .await;
    }
    let (wallet, store) = restored_wallet(sdk).await;

    for index in [0, 1] {
        wallet
            .wallet_manager()
            .write()
            .await
            .info_mut(&wallet.wallet_id())
            .core_wallet
            .metadata
            .synced_height = 500;
        wallet
            .identity()
            .load_identity_by_index_from_seed(index, &SEED)
            .await
            .unwrap()
            .unwrap();

        let rewinds: Vec<_> = store
            .take()
            .into_iter()
            .filter(|changeset| !changeset.account_registrations.is_empty())
            .map(|changeset| changeset.core.expect("the scan position"))
            .map(|core| (core.synced_height, core.synced_height_is_rewind))
            .collect();
        assert_eq!(rewinds, [(Some(0), true)], "identity {index}");
    }
}

#[tokio::test]
async fn should_register_the_top_up_account_a_known_identity_lacks() {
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
    let load = || async {
        wallet
            .identity()
            .load_identity_by_index_from_seed(0, &SEED)
            .await
            .unwrap()
            .unwrap();
        store
            .take()
            .iter()
            .map(|changeset| changeset.account_registrations.len())
            .sum::<usize>()
    };

    assert_eq!(load().await, 1);
    assert_eq!(
        load().await,
        0,
        "a wallet that holds the account keeps its scan"
    );
    lookup_support::forget_top_up_accounts(&wallet).await;
    assert_eq!(load().await, 1);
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

/// An index whose hash more identities hold than the wallet reads is not reported as empty, though
/// none of those it read is the wallet's.
#[tokio::test]
async fn should_not_report_an_index_whose_hash_too_many_identities_hold_as_empty() {
    let holders = too_many_hash160_holders(&SEED, NETWORK, 0);
    let mut sdk = dash_sdk::Sdk::new_mock();
    expect_hash160_holders_at_index(&mut sdk, &SEED, NETWORK, 0, &holders).await;
    let (wallet, _) = restored_wallet(sdk).await;
    let loaded = wallet
        .identity()
        .load_identity_by_index_from_seed(0, &SEED)
        .await;
    assert_matches!(loaded, Err(PlatformWalletError::InvalidIdentityData(message))
        if message.contains("more identities hold a master key"));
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

/// What another device with the same recovery phrase added to the identity this wallet holds:
/// each key as `(key id, type, slot it is derived at)`.
fn with_added_keys(identity: &Identity, added: &[(u32, KeyType, u32)]) -> Identity {
    let mut updated = identity.clone();
    for &(id, key_type, slot) in added {
        let derived = derive_identity_key_from_seed(&SEED, NETWORK, key_type, 0, slot).unwrap();
        updated.add_public_key(
            IdentityPublicKeyV0 {
                id,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::HIGH,
                contract_bounds: None,
                key_type,
                read_only: false,
                data: BinaryData::new(derived.public_key_data),
                disabled_at: None,
            }
            .into(),
        );
    }
    updated.set_revision(identity.revision() + 1);
    updated
}

/// A wallet holding `held` at index 0, whose fetches answer `answer`.
async fn wallet_holding(
    held: &Identity,
    answer: Identity,
) -> (Arc<PlatformWallet>, Arc<CapturingStore>) {
    let mut sdk = dash_sdk::Sdk::new_mock();
    sdk.mock()
        .expect_fetch(held.id(), Some(answer))
        .await
        .unwrap();
    let (wallet, store) = restored_wallet(sdk).await;
    let mut wm = wallet.identity().core.wallet_manager.write().await;
    wm.info_mut(&wallet.wallet_id())
        .identity_manager
        .add_identity_unstored(held.clone(), 0, wallet.wallet_id())
        .unwrap();
    drop(wm);
    (wallet, store)
}

fn stored_slot(store: &CapturingStore, identity_id: Identifier, key_id: u32) -> Option<(u32, u32)> {
    let stored = store.stored_key(identity_id, key_id).unwrap();
    assert_eq!(
        stored.wallet_id.is_some(),
        stored.derivation_indices.is_some()
    );
    stored
        .derivation_indices
        .map(|indices| (indices.identity_index, indices.key_index))
}

#[tokio::test]
async fn should_link_a_key_another_device_added_only_to_the_slot_that_derives_it() {
    let held = bip32_identity(0, 0x01);
    let id = held.id();
    let updated = with_added_keys(
        &held,
        &[
            (1, KeyType::ECDSA_SECP256K1, 1),
            (2, KeyType::ML_DSA_65, 2),
            (3, KeyType::ECDSA_HASH160, 3),
            (4, KeyType::ECDSA_SECP256K1, 9),
            (5, KeyType::ML_DSA_44, 9),
        ],
    );
    let own = || -> WalletResult<Zeroizing<[u8; 64]>> { Ok(Zeroizing::new(SEED)) };
    let locked = || -> WalletResult<Zeroizing<[u8; 64]>> {
        Err(PlatformWalletError::KeyDerivation("locked".to_string()))
    };
    let another = || -> WalletResult<Zeroizing<[u8; 64]>> { Ok(Zeroizing::new([8; 64])) };
    let readers: [(&str, Option<IdentityKeySeedResolver<'_>>, bool); 4] = [
        ("the wallet's seed", Some(&own), true),
        ("a seed that cannot be read", Some(&locked), false),
        ("another wallet's seed", Some(&another), false),
        ("no seed, as a background read", None, false),
    ];
    for (case, key_seed, linked) in readers {
        let (wallet, store) = wallet_holding(&held, updated.clone()).await;
        let refreshed = wallet
            .identity()
            .refresh_identity(&id, key_seed)
            .await
            .unwrap();
        assert_eq!(refreshed.public_keys(), updated.public_keys(), "{case}");
        for key_id in 1..=3 {
            assert_eq!(
                stored_slot(&store, id, key_id),
                linked.then_some((0, key_id)),
                "key {key_id}, {case}"
            );
        }
        for key_id in 4..=5 {
            assert_eq!(
                stored_slot(&store, id, key_id),
                None,
                "key {key_id}, derived at another slot, {case}"
            );
        }
    }
}

/// The background read takes a new key in first, and the refresh the user asks for then finds
/// nothing new on Platform. It checks the key all the same, and reads the seed for it once.
#[tokio::test]
async fn should_link_a_key_a_background_read_took_in_and_read_the_seed_once() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let held = bip32_identity(0, 0x01);
    let id = held.id();
    let updated = with_added_keys(&held, &[(1, KeyType::ML_DSA_65, 1)]);
    let (wallet, store) = wallet_holding(&held, updated).await;
    let wallet = wallet.identity();
    let reads = AtomicUsize::new(0);
    let locked = || -> WalletResult<Zeroizing<[u8; 64]>> {
        reads.fetch_add(1, Ordering::SeqCst);
        Err(PlatformWalletError::KeyDerivation("locked".to_string()))
    };
    let own = || -> WalletResult<Zeroizing<[u8; 64]>> {
        reads.fetch_add(1, Ordering::SeqCst);
        Ok(Zeroizing::new(SEED))
    };

    wallet
        .fetch_and_fold_identity(&id, FoldStoreFailure::Return)
        .await
        .unwrap();
    assert_eq!(stored_slot(&store, id, 1), None);

    // A failed read leaves the key to the next refresh.
    wallet.refresh_identity(&id, Some(&locked)).await.unwrap();
    assert_eq!(stored_slot(&store, id, 1), None);
    wallet.refresh_identity(&id, Some(&own)).await.unwrap();
    assert_eq!(stored_slot(&store, id, 1), Some((0, 1)));
    assert_eq!(reads.load(Ordering::SeqCst), 2);

    wallet.refresh_identity(&id, Some(&own)).await.unwrap();
    assert_eq!(
        reads.load(Ordering::SeqCst),
        2,
        "every key was checked already"
    );
}

/// A refused store of the checked keys is returned, after the refresh itself was stored, and the
/// next refresh checks the same keys again.
#[tokio::test]
async fn should_check_a_key_again_when_storing_its_slot_failed() {
    let held = bip32_identity(0, 0x01);
    let id = held.id();
    let updated = with_added_keys(&held, &[(1, KeyType::ML_DSA_65, 1)]);
    let mut sdk = dash_sdk::Sdk::new_mock();
    sdk.mock()
        .expect_fetch(id, Some(updated.clone()))
        .await
        .unwrap();
    let host = Arc::new(RecordingPersister::new());
    let manager = PlatformWalletManager::new(Arc::new(sdk), host.clone(), Arc::new(Events));
    let wallet = manager.seeded_wallet(NETWORK, &SEED).await;
    let wallet = wallet.identity();
    {
        let mut wm = wallet.core.wallet_manager.write().await;
        wm.info_mut(&wallet.core.wallet_id)
            .identity_manager
            .add_identity_unstored(held.clone(), 0, wallet.core.wallet_id)
            .unwrap();
    }
    let slot_of_added_key = || {
        host.committed(&wallet.core.wallet_id)
            .into_iter()
            .rev()
            .filter_map(|changeset| changeset.identity_keys)
            .find_map(|keys| keys.upserts.get(&(id, 1)).cloned())
            .expect("the refresh stored the key")
            .derivation_indices
            .map(|indices| (indices.identity_index, indices.key_index))
    };

    // The seed is read between the two stores, so only the second one is refused.
    let own_then_refuse = || -> WalletResult<Zeroizing<[u8; 64]>> {
        host.fail_next_store(PersistenceErrorKind::Constraint);
        Ok(Zeroizing::new(SEED))
    };
    let refused = wallet.refresh_identity(&id, Some(&own_then_refuse)).await;
    assert_matches!(refused, Err(PlatformWalletError::PersisterStore(_)));
    assert_eq!(slot_of_added_key(), None);
    {
        let wm = wallet.core.wallet_manager.read().await;
        let info = wm.info(&wallet.core.wallet_id);
        let cached = info.identity_manager.identity(&id).unwrap();
        assert_eq!(
            cached.identity.public_keys(),
            updated.public_keys(),
            "the wallet took the refresh in"
        );
    }

    let own = || -> WalletResult<Zeroizing<[u8; 64]>> { Ok(Zeroizing::new(SEED)) };
    wallet.refresh_identity(&id, Some(&own)).await.unwrap();
    assert_eq!(slot_of_added_key(), Some((0, 1)));
}

/// A wallet that only watches an identity has no slot to check its keys against.
#[tokio::test]
async fn should_not_read_the_seed_for_an_identity_the_wallet_only_watches() {
    let watched = bip32_identity(0, 0x01);
    let mut sdk = dash_sdk::Sdk::new_mock();
    sdk.mock()
        .expect_fetch(watched.id(), Some(watched.clone()))
        .await
        .unwrap();
    let (wallet, store) = restored_wallet(sdk).await;
    let wallet = wallet.identity();
    {
        let mut wm = wallet.core.wallet_manager.write().await;
        wm.info_mut(&wallet.core.wallet_id)
            .identity_manager
            .add_out_of_wallet_identity(watched.clone(), &wallet.persister)
            .unwrap();
    }
    let never = || -> WalletResult<Zeroizing<[u8; 64]>> { panic!("nothing to check") };

    wallet
        .refresh_identity(&watched.id(), Some(&never))
        .await
        .unwrap();
    assert!(store
        .stored_key(watched.id(), 0)
        .is_none_or(|row| { row.wallet_id.is_none() && row.derivation_indices.is_none() }));
}

/// A wallet managing `identity` on a mock SDK where Platform holds the identity and stores
/// `nonce` as its identity nonce.
async fn wallet_managing(identity: &Identity, nonce: u64) -> (Arc<PlatformWallet>, dash_sdk::Sdk) {
    let mut sdk = fixtures::latest_sdk();
    sdk.mock()
        .expect_fetch::<Identity, _>(identity.id(), Some(identity.clone()))
        .await
        .unwrap();
    store_identity_nonce(&mut sdk, identity.id(), nonce).await;
    let wallet = WalletScenario::on(sdk.clone())
        .managing(identity.clone())
        .wallet()
        .await;
    (wallet, sdk)
}

/// Platform stores `nonce` as the identity nonce of `identity_id` from here on.
async fn store_identity_nonce(sdk: &mut dash_sdk::Sdk, identity_id: Identifier, nonce: u64) {
    sdk.mock()
        .remove_fetch_expectation::<IdentityNonceFetcher, _>(identity_id)
        .await;
    sdk.mock()
        .expect_fetch(identity_id, Some(IdentityNonceFetcher(nonce)))
        .await
        .unwrap();
}

/// The identity nonce the identity's next transition signs over.
async fn next_transition_nonce(sdk: &dash_sdk::Sdk, identity_id: Identifier) -> u64 {
    sdk.get_identity_nonce(identity_id, true, None)
        .await
        .expect("an identity nonce")
}

/// #7686: another client changed the identity after this wallet last read its nonce. Without
/// a refresh the wallet signs the nonce that client used, which Platform refuses (40204).
/// After a refresh of the identity the next transition signs the one after it.
#[tokio::test]
async fn should_sign_past_another_clients_nonce_after_refreshing_the_identity() {
    let identity = bip32_identity(0, 0x01);
    let id = identity.id();
    let (wallet, mut sdk) = wallet_managing(&identity, 10).await;
    assert_eq!(next_transition_nonce(&sdk, id).await, 11);
    // Platform executed this wallet's transition, then one of another client.
    store_identity_nonce(&mut sdk, id, 12).await;

    wallet.identity().refresh_identity(&id, None).await.unwrap();

    assert_eq!(next_transition_nonce(&sdk, id).await, 13);
}

/// A refresh never brings back a nonce this wallet signed: Platform has not yet seen the
/// transitions it sent, and the next one still signs the nonce after them.
#[tokio::test]
async fn should_not_sign_a_nonce_again_after_refreshing_the_identity() {
    let identity = bip32_identity(0, 0x01);
    let id = identity.id();
    let (wallet, sdk) = wallet_managing(&identity, 10).await;
    for expected in 11..=13 {
        assert_eq!(next_transition_nonce(&sdk, id).await, expected);
    }

    wallet.identity().refresh_identity(&id, None).await.unwrap();

    assert_eq!(next_transition_nonce(&sdk, id).await, 14);
}

/// The same for the identity's nonce on a contract, which a document or a token transition
/// signs.
#[tokio::test]
async fn should_sign_past_another_clients_contract_nonce_after_refreshing_the_identity() {
    let identity = bip32_identity(0, 0x01);
    let id = identity.id();
    let contract_id = Identifier::from([9; 32]);
    let (wallet, mut sdk) = wallet_managing(&identity, 10).await;
    let store = |sdk: &mut dash_sdk::Sdk, nonce| {
        let mut sdk = sdk.clone();
        async move {
            sdk.mock()
                .remove_fetch_expectation::<IdentityContractNonceFetcher, _>((id, contract_id))
                .await;
            sdk.mock()
                .expect_fetch((id, contract_id), Some(IdentityContractNonceFetcher(nonce)))
                .await
                .unwrap();
        }
    };
    let next = |sdk: &dash_sdk::Sdk| {
        let sdk = sdk.clone();
        async move {
            sdk.get_identity_contract_nonce(id, contract_id, true, None)
                .await
                .expect("an identity contract nonce")
        }
    };
    store(&mut sdk, 4).await;
    assert_eq!(next(&sdk).await, 5);
    store(&mut sdk, 6).await;

    wallet.identity().refresh_identity(&id, None).await.unwrap();

    assert_eq!(next(&sdk).await, 7);
}

/// Loading an identity the wallet already holds is a proved read of it too: the next
/// transition signs past what another client did meanwhile.
#[tokio::test]
async fn should_sign_past_another_clients_nonce_after_loading_a_held_identity_again() {
    let on_chain = bip32_identity(0, 0x01);
    let id = on_chain.id();
    let mut sdk = dash_sdk::Sdk::new_mock();
    expect_index_lookups(
        &mut sdk,
        &SEED,
        NETWORK,
        0,
        &[(KeyType::ECDSA_SECP256K1, on_chain.clone())],
    )
    .await;
    store_identity_nonce(&mut sdk, id, 10).await;
    let (wallet, _store) = restored_wallet(sdk.clone()).await;
    let load = || async {
        wallet
            .identity()
            .load_identity_by_index_from_seed(0, &SEED)
            .await
            .unwrap()
            .unwrap()
    };
    load().await;
    assert_eq!(next_transition_nonce(&sdk, id).await, 11);
    store_identity_nonce(&mut sdk, id, 12).await;

    load().await;

    assert_eq!(next_transition_nonce(&sdk, id).await, 13);
}
