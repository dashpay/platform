use super::super::{
    identity_handle::{
        derive_ecdsa_identity_auth_keypair_from_master, derive_identity_key_from_seed,
    },
    master_key_lookup::{
        test_support as lookup_support,
        test_support::{expect_index_lookups, expect_one_index_lookup},
    },
};
use crate::test_support::scenario::WalletScenario;
use crate::test_support::signing::CapturingStore;
use crate::{
    changeset::IdentityKeyDerivationIndices, events::EventHandler, test_support::prelude::*,
};
use dash_sdk::platform::identity_keys::NEW_IDENTITY_MASTER_KEY_TYPE;
use dash_sdk::query_types::{IdentityContractNonceFetcher, IdentityNonceFetcher};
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

    wallet.identity().refresh_identity(&id).await.unwrap();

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

    wallet.identity().refresh_identity(&id).await.unwrap();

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

    wallet.identity().refresh_identity(&id).await.unwrap();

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
