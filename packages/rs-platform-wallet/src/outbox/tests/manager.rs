//! What the wallet manager does with its pending operation store.

use std::sync::Arc;

use dashcore::Network;

use super::{dispatched, gate, probe, stored, ScriptedStore, OTHER_WALLET};
use crate::error::PlatformWalletError;
use crate::outbox::kind::Attribution;
use crate::outbox::record::OperationState;
use crate::outbox::store::{InMemoryOutboxStore, OutboxStore};
use crate::test_support::persisters::RecordingPersister;
use crate::test_support::{test_platform_wallet_manager_over, test_platform_wallet_manager_with};
use crate::wallet::platform_wallet::WalletId;
use crate::PlatformWalletManager;

/// A manager with one wallet, over a store the test can read and fail.
async fn manager_over_a_store() -> (
    Arc<PlatformWalletManager<RecordingPersister>>,
    WalletId,
    Arc<ScriptedStore>,
) {
    let store = ScriptedStore::over(Arc::new(InMemoryOutboxStore::new()));
    let (manager, wallet_id) = test_platform_wallet_manager_over(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .build()
            .expect("mock sdk"),
        Arc::new(RecordingPersister::new()),
        store.clone(),
    )
    .await;
    (manager, wallet_id, store)
}

#[tokio::test]
async fn should_purge_a_removed_wallets_operations_and_keep_another_wallets() {
    let (manager, wallet_id, store) = manager_over_a_store().await;
    let removed = dispatched(&*store, wallet_id, probe(Attribution::Unknown));
    let kept = dispatched(&*store, OTHER_WALLET, probe(Attribution::Unknown));

    manager.remove_wallet(&wallet_id).await.expect("remove");

    assert_eq!(store.get(removed).expect("get"), None);
    assert!(store.open_operations(wallet_id).expect("open").is_empty());
    assert_eq!(
        store.gate_holder(wallet_id, &[gate(1)]).expect("holder"),
        None
    );
    assert_eq!(stored(&*store, kept).state, OperationState::Dispatched);
    assert!(manager.get_wallet(&wallet_id).await.is_none());
}

#[tokio::test]
async fn should_refuse_the_removal_with_nothing_torn_down_when_the_purge_fails() {
    let (manager, wallet_id, store) = manager_over_a_store().await;
    let id = dispatched(&*store, wallet_id, probe(Attribution::Unknown));
    let wallet = manager.get_wallet(&wallet_id).await.expect("the wallet");
    store.fail("purge_wallet");

    let removal = manager.remove_wallet(&wallet_id).await;

    assert!(
        matches!(&removal, Err(PlatformWalletError::PendingOperationStore(_))),
        "{:?}",
        removal.err()
    );
    // Still registered, still the same generation, its record still there.
    let still = manager.get_wallet(&wallet_id).await.expect("the wallet");
    assert!(Arc::ptr_eq(&still, &wallet));
    assert!(wallet.core().is_current_generation().await);
    assert_eq!(stored(&*store, id).state, OperationState::Dispatched);

    // Once the store answers again, the removal goes through.
    store.heal();
    manager.remove_wallet(&wallet_id).await.expect("remove");
    assert_eq!(store.get(id).expect("get"), None);
}

/// The list serves only to forget what was noted of the operations, so one
/// that fails does not keep the wallet.
#[tokio::test]
async fn should_remove_a_wallet_whose_operations_cannot_be_listed() {
    let (manager, wallet_id, store) = manager_over_a_store().await;
    let id = dispatched(&*store, wallet_id, probe(Attribution::Unknown));
    store.fail("open_operations");

    manager.remove_wallet(&wallet_id).await.expect("remove");

    assert_eq!(store.get(id).expect("get"), None);
    assert!(manager.get_wallet(&wallet_id).await.is_none());
}

#[tokio::test]
async fn should_build_with_an_in_memory_store_by_default() {
    let (manager, wallet_id) =
        test_platform_wallet_manager_with(Arc::new(RecordingPersister::new())).await;

    manager.remove_wallet(&wallet_id).await.expect("remove");

    assert!(manager.get_wallet(&wallet_id).await.is_none());
}
