use super::super::identity_handle::{
    derive_ecdsa_identity_auth_keypair_from_master, derive_identity_key_from_seed,
};
use super::super::master_key_lookup::test_support as lookup_support;
use super::super::master_key_lookup::test_support::{
    expect_index_lookups, expect_one_index_lookup,
};
use super::super::signing_key::tests::CapturingStore;
use crate::changeset::IdentityKeyDerivationIndices;
use crate::error::PlatformWalletError;
use crate::events::{EventHandler, PlatformEventHandler};
use crate::{PlatformWallet, PlatformWalletManager};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use key_wallet::bip32::ExtendedPrivKey;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::Network;
use std::sync::Arc;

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
    let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
    expect_index_lookups(
        &mut sdk,
        &SEED,
        NETWORK,
        0,
        &[(KeyType::ML_DSA_65, on_chain.clone())],
    )
    .await;
    let (wallet, store) = restored_wallet(sdk).await;

    let loaded = wallet
        .identity()
        .load_identity_by_index_from_seed(0, &SEED)
        .await
        .unwrap()
        .expect("the identity at index 0 is found");
    assert_eq!(loaded.id(), on_chain.id());

    let stored = store.take();
    let upserts = &stored
        .iter()
        .find_map(|changeset| changeset.identity_keys.as_ref())
        .unwrap()
        .upserts;
    assert_eq!(upserts.len(), 4);
    for key_id in 0..4 {
        let row = &upserts[&(on_chain.id(), key_id)];
        assert_eq!(row.public_key.key_type(), KeyType::ML_DSA_65);
        assert_eq!(
            row.derivation_indices,
            Some(IdentityKeyDerivationIndices {
                identity_index: 0,
                key_index: key_id,
            }),
            "key {key_id} carries its breadcrumb"
        );
    }
}

#[tokio::test]
async fn should_still_load_an_identity_registered_with_a_secp256k1_master_key() {
    let on_chain = bip32_identity(1, 0x01);
    let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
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
        .expect("the identity at index 1 is found");
    assert_eq!(loaded.id(), on_chain.id());
}

#[tokio::test]
async fn should_report_an_empty_index_only_when_every_lookup_found_no_identity() {
    let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
    expect_index_lookups(&mut sdk, &SEED, NETWORK, 0, &[]).await;
    // Index 1: the mock has an answer for the secp256k1 lookup alone.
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
    std::assert_matches!(
        unanswered,
        Err(PlatformWalletError::InvalidIdentityData(_)),
        "an index with an unanswered lookup is not empty: {unanswered:?}"
    );
}

#[tokio::test]
async fn should_keep_the_identity_a_wallet_holds_at_an_index() {
    let post_quantum = post_quantum_identity(0, 0x65);
    let bip32 = bip32_identity(0, 0x01);

    // The wallet holds the secp256k1 identity at the index, and both are found there:
    // it keeps the one it holds.
    let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
    expect_index_lookups(
        &mut sdk,
        &SEED,
        NETWORK,
        0,
        &[
            (KeyType::ML_DSA_65, post_quantum.clone()),
            (KeyType::ECDSA_SECP256K1, bip32.clone()),
        ],
    )
    .await;
    let (wallet, _) = restored_wallet(sdk).await;
    {
        let mut wm = wallet.identity().core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet.wallet_id()).unwrap();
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
        let info = wm.get_wallet_info(&wallet.wallet_id()).unwrap();
        assert!(info.identity_manager.identity(&post_quantum.id()).is_none());
        assert_eq!(
            info.identity_manager
                .identity_id_at_index(&wallet.wallet_id(), 0),
            Some(bip32.id())
        );
    }

    // A wallet that holds neither takes the post-quantum one.
    let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
    expect_index_lookups(
        &mut sdk,
        &SEED,
        NETWORK,
        0,
        &[
            (KeyType::ML_DSA_65, post_quantum.clone()),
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
    let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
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
    let info = wm.get_wallet_info(&wallet.wallet_id()).unwrap();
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
    let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
    expect_index_lookups(
        &mut sdk,
        &SEED,
        NETWORK,
        0,
        &[(KeyType::ML_DSA_65, post_quantum.clone())],
    )
    .await;
    let (wallet, _) = restored_wallet(sdk).await;
    {
        let mut wm = wallet.identity().core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet.wallet_id()).unwrap();
        info.identity_manager
            .add_identity_unstored(bip32.clone(), 0, wallet.wallet_id())
            .unwrap();
    }

    let result = wallet
        .identity()
        .load_identity_by_index_from_seed(0, &SEED)
        .await;
    std::assert_matches!(result, Err(PlatformWalletError::InvalidIdentityData(_)));
    let wm = wallet.identity().core.wallet_manager.read().await;
    let info = wm.get_wallet_info(&wallet.wallet_id()).unwrap();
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
    // Registered at index 0 the way registration does it: MASTER, HIGH
    // and CRITICAL auth keys at key ids 0..=2, all from the seed.
    let levels = [
        SecurityLevel::MASTER,
        SecurityLevel::HIGH,
        SecurityLevel::CRITICAL,
    ];
    let mut public_keys: std::collections::BTreeMap<_, IdentityPublicKey> = (0u32..)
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
    // Key 3: the ML_DSA_65 key the wallet derives at (0, 3). Key 4: a valid
    // SLH_DSA_SHA2_128S key of the wallet, but the one of slot (0, 9).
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

    let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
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
        .expect("the identity at index 0 is found");

    let stored = store.take();
    let identity_changesets: Vec<_> = stored
        .iter()
        .filter(|changeset| changeset.identities.is_some() || changeset.identity_keys.is_some())
        .collect();
    assert_eq!(
        identity_changesets.len(),
        1,
        "the identity and its keys go out together: {identity_changesets:?}"
    );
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
            }),
            "key {key_id} carries its breadcrumb"
        );
    }
}

#[tokio::test]
async fn should_refuse_a_load_through_a_handle_whose_wallet_was_recreated() {
    let network = NETWORK;
    let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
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

    std::assert_matches!(
        result,
        Err(PlatformWalletError::WalletNotFound(_)),
        "a stale handle's load is refused: {result:?}"
    );
}
