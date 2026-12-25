use crate::test_support::prelude::*;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};

use super::REMOVE_WALLET_MIDPOINT_HOOK;
use crate::{
    changeset::PlatformWalletChangeSet,
    test_support::{
        test_platform_wallet_manager, test_platform_wallet_manager_with, RecordingPersister,
    },
    wallet::{core::WalletGeneration, identity::state::managed_identity::ManagedIdentity},
};
use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;

const SHARED_IDENTITY_ID: [u8; 32] = [0x1D; 32];

const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
     abandon abandon abandon abandon abandon about";

/// Clears [`REMOVE_WALLET_MIDPOINT_HOOK`] on drop, including on panic, so a failing assertion can
/// never leave the hook armed for another test in the same binary.
struct MidpointHookGuard;

impl Drop for MidpointHookGuard {
    fn drop(&mut self) {
        if let Ok(mut slot) = REMOVE_WALLET_MIDPOINT_HOOK.lock() {
            *slot = None;
        }
    }
}

#[tokio::test]
async fn removal_leaves_a_generation_registered_during_it_intact() {
    let (manager, wallet_id) = test_platform_wallet_manager().await;
    let original = manager.registered_wallet(&wallet_id).await;

    let identity_id = Identifier::new(SHARED_IDENTITY_ID);
    {
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        let identity = Identity::new_with_id_and_keys(
            identity_id,
            Default::default(),
            PlatformVersion::latest(),
        )
        .unwrap();
        info.identity_manager
            .wallet_identities
            .entry(wallet_id)
            .or_default()
            .insert(0, ManagedIdentity::new(identity, 0));
    }
    manager
        .identity_sync_manager
        .register_identity(identity_id, [])
        .await;

    let recreated: Arc<Mutex<Option<Arc<PlatformWallet>>>> = Arc::new(Mutex::new(None));

    let _hook_guard = MidpointHookGuard;
    {
        let manager_for_hook = Arc::clone(&manager);
        let recreated_slot = Arc::clone(&recreated);
        // One-shot: the re-registration must not recurse into a later
        // removal, and no other test in this binary may see the hook.
        let fired = AtomicBool::new(false);
        *REMOVE_WALLET_MIDPOINT_HOOK.lock().unwrap() = Some(Box::new(move |id| {
            let already_fired = fired.swap(true, Ordering::SeqCst);
            let manager = Arc::clone(&manager_for_hook);
            let recreated_slot = Arc::clone(&recreated_slot);
            let id = *id;
            Box::pin(async move {
                if already_fired {
                    return;
                }
                let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap();
                let seed_bytes = mnemonic.to_seed("");
                let wallet = manager
                    .create_wallet_from_seed_bytes(
                        Network::Testnet,
                        &seed_bytes,
                        WalletAccountCreationOptions::Default,
                        Some(0),
                    )
                    .await
                    .unwrap();
                assert_eq!(wallet.wallet_id(), id);
                manager
                    .identity_sync_manager
                    .register_identity(Identifier::new(SHARED_IDENTITY_ID), [])
                    .await;
                assert!(manager
                    .txo_reconciler()
                    .claim_without_gate(&id, 0)
                    .is_some());
                *recreated_slot.lock().unwrap() = Some(wallet);
            })
        }));
    }

    let torn_down: Arc<Mutex<Option<Arc<WalletGeneration>>>> = Arc::new(Mutex::new(None));
    let torn_down_slot = Arc::clone(&torn_down);

    let removed = manager
        .remove_wallet_with_teardown(&wallet_id, move |wallet| {
            *torn_down_slot.lock().unwrap() = Some(Arc::clone(wallet.generation()));
        })
        .await
        .unwrap();

    let recreated = recreated.lock().unwrap().clone().unwrap();
    assert!(!Arc::ptr_eq(original.generation(), recreated.generation()));

    assert!(Arc::ptr_eq(removed.generation(), original.generation()));

    let torn_down = torn_down.lock().unwrap().clone().unwrap();
    assert!(Arc::ptr_eq(&torn_down, original.generation()));

    let still_registered = manager.registered_wallet(&wallet_id).await;
    assert!(Arc::ptr_eq(
        still_registered.generation(),
        recreated.generation()
    ));

    assert!(recreated.core().is_current_generation().await);

    assert!(!original.core().is_current_generation().await);

    assert!(
        manager
            .identity_sync_manager
            .is_identity_registered(&identity_id)
            .await
    );

    let reconciler = manager.txo_reconciler();
    let (_, held) = match reconciler.heal_page_held(&wallet_id, 0).await {
        Some(crate::manager::txo_reconcile::TxoReconcileRead::Page(page, held)) => (page, held),
        other => panic!("G2's claim must still read a heal page, got {other:?}"),
    };
    drop(held);
    reconciler.heal_page_applied(&wallet_id);
    reconciler.finish(
        &wallet_id,
        crate::manager::txo_reconcile::TxoReconcileFinish::Ran,
    );
    let next = reconciler.claim_without_gate(&wallet_id, 0).unwrap();
    assert_ne!(
        next.start,
        crate::manager::txo_reconcile::TxoReconcileStart::Heal { resumed: false }
    );
    reconciler.finish(
        &wallet_id,
        crate::manager::txo_reconcile::TxoReconcileFinish::NotRun,
    );
}

#[tokio::test]
async fn should_store_nothing_through_a_removed_wallets_handle() {
    let recorder = Arc::new(RecordingPersister::new().committing_inline());
    let (manager, wallet_id) = test_platform_wallet_manager_with(Arc::clone(&recorder)).await;
    let removed = manager.registered_wallet(&wallet_id).await;
    removed
        .persister()
        .store(PlatformWalletChangeSet::default())
        .expect("a registered wallet stores");

    manager.remove_wallet(&wallet_id).await.unwrap();
    let stored_by_then = recorder.stored().len();

    assert!(removed
        .persister()
        .store(PlatformWalletChangeSet::default())
        .is_err_and(|error| !error.is_transient()));
    removed.queue_persist(PlatformWalletChangeSet::default());
    assert_eq!(recorder.stored().len(), stored_by_then);

    let seed_bytes = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let recreated = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed_bytes,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .unwrap();
    assert_eq!(recreated.wallet_id(), wallet_id);
    let stored_by_the_registration = recorder.stored().len();

    recreated
        .persister()
        .store(PlatformWalletChangeSet::default())
        .expect("the wallet registered again stores");
    assert!(removed
        .persister()
        .store(PlatformWalletChangeSet::default())
        .is_err());
    assert_eq!(recorder.stored().len(), stored_by_the_registration + 1);
}

#[tokio::test]
async fn should_not_move_a_replacement_wallets_addresses_through_an_old_handle() {
    let recorder = Arc::new(RecordingPersister::new().committing_inline());
    let (manager, wallet_id) = test_platform_wallet_manager_with(Arc::clone(&recorder)).await;
    let replaced = manager.registered_wallet(&wallet_id).await;
    let first = replaced
        .core()
        .next_receive_address_for_account(0)
        .await
        .unwrap();

    manager.remove_wallet(&wallet_id).await.unwrap();
    let seed_bytes = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let replacement = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed_bytes,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .unwrap();
    assert_eq!(replacement.wallet_id(), wallet_id);

    assert_matches!(
        replaced.core().next_receive_address_for_account(0).await,
        Err(PlatformWalletError::WalletNotFound(_))
    );
    assert_matches!(
        replaced.core().next_change_address_for_account(0).await,
        Err(PlatformWalletError::WalletNotFound(_))
    );
    assert_matches!(
        replaced
            .core()
            .set_gap_limit(AccountTypePreference::BIP44, 0, 1)
            .await,
        Err(PlatformWalletError::WalletNotFound(_))
    );

    assert_eq!(
        replacement
            .core()
            .next_receive_address_for_account(0)
            .await
            .unwrap(),
        first
    );
}
