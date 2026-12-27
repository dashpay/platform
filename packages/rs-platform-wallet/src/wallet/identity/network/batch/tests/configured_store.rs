//! The store `PlatformWalletManager::configure_shielded` opens is the batch store of every
//! wallet of that manager, with no shielded binding.

use super::*;
use crate::changeset::PlatformWalletPersistence;
use crate::test_support::scenario::WalletScenario;
use crate::wallet::shielded::viewing_key_bind_tests::CapturingPersistence;
use crate::wallet::shielded::{FileBackedShieldedStore, NetworkShieldedCoordinator};
use crate::PlatformWalletManager;
use dashcore::Network;
use std::path::Path;
use std::sync::Weak;
use std::time::Duration;

/// The seed of the wallet [`WalletScenario`] creates.
const SEED: [u8; 64] = [7; 64];

fn scenario(sdk: &Sdk) -> WalletScenario {
    WalletScenario::on(sdk.clone()).managing(owner(vec![key(
        17,
        Purpose::AUTHENTICATION,
        SecurityLevel::CRITICAL,
    )]))
}

/// The store `manager` configured, as its coordinator holds it.
async fn configured_store<P: PlatformWalletPersistence + 'static>(
    manager: &PlatformWalletManager<P>,
) -> Arc<dyn PendingBatchStore> {
    let coordinator = manager.shielded_coordinator().await.unwrap();
    coordinator.store().clone()
}

fn no_store(wallet: &PlatformWallet) -> bool {
    matches!(
        wallet.pending_batch_store(),
        Err(PlatformWalletError::PendingBatchStoreUnavailable)
    )
}

/// Drop `manager`, as at the end of a process, and wait until nothing keeps `store` open.
async fn close<P: PlatformWalletPersistence + 'static>(
    manager: Arc<PlatformWalletManager<P>>,
    store: Weak<dyn PendingBatchStore>,
) {
    drop(manager);
    tokio::time::timeout(Duration::from_secs(30), async {
        while store.strong_count() > 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("nothing keeps the store open once its manager is dropped");
}

async fn keep_two_mints(wallet: &PlatformWallet) -> PendingBatch {
    let store = wallet.pending_batch_store().unwrap();
    wallet
        .identity()
        .prepare_batch(
            &OWNER,
            two_mints(),
            &TestSigner,
            Default::default(),
            &*store,
        )
        .await
        .unwrap()
        .into_record()
}

#[tokio::test]
async fn should_give_a_wallet_added_before_shielded_was_configured_the_configured_store() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("shielded.sqlite");
    let (manager, wallet) = scenario(&batch_sdk(0).await).build().await;
    assert!(no_store(&wallet));

    manager.configure_shielded(&path).await.unwrap();

    assert!(!wallet.is_shielded_bound().await);
    let configured = configured_store(&manager).await;
    assert!(Arc::ptr_eq(
        &wallet.pending_batch_store().unwrap(),
        &configured
    ));
    // Configuring the same file again opens no second store and detaches no wallet.
    manager.configure_shielded(&path).await.unwrap();
    assert!(Arc::ptr_eq(
        &wallet.pending_batch_store().unwrap(),
        &configured
    ));
    assert!(Arc::ptr_eq(&configured_store(&manager).await, &configured));
}

#[tokio::test]
async fn should_give_a_wallet_added_after_shielded_was_configured_the_configured_store() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("shielded.sqlite");
    let (manager, first) = scenario(&batch_sdk(0).await).build().await;
    manager.configure_shielded(&path).await.unwrap();
    let configured = configured_store(&manager).await;

    let created = manager.seeded_wallet(Network::Testnet, &[9; 64]).await;
    assert!(Arc::ptr_eq(
        &created.pending_batch_store().unwrap(),
        &configured
    ));

    // A wallet removed and registered again is a new session of the same manager.
    manager.remove_wallet(&first.wallet_id()).await.unwrap();
    let again = manager.seeded_wallet(Network::Testnet, &SEED).await;
    assert_eq!(again.wallet_id(), first.wallet_id());
    assert!(Arc::ptr_eq(
        &again.pending_batch_store().unwrap(),
        &configured
    ));
}

#[tokio::test]
async fn should_list_and_resolve_a_batch_with_no_shielded_bind() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("shielded.sqlite");
    let (manager, wallet) = scenario(&batch_sdk(0).await).build().await;
    manager.configure_shielded(&path).await.unwrap();
    let kept = keep_two_mints(&wallet).await;
    assert_eq!(kept.held_nonces(), reserved(1, 2).as_slice());
    assert_eq!(
        wallet.pending_batches(OWNER).await.unwrap(),
        vec![kept.clone()]
    );
    let store = Arc::downgrade(&wallet.pending_batch_store().unwrap());
    drop(wallet);
    close(manager, store).await;

    // A restart: a fresh SDK, manager and wallet over the same file, and still no bind.
    let restarted = batch_sdk(0).await;
    let (manager, wallet) = scenario(&restarted).build().await;
    assert!(no_store(&wallet));
    manager.configure_shielded(&path).await.unwrap();
    assert!(!wallet.is_shielded_bound().await);
    assert_eq!(
        wallet.pending_batches(OWNER).await.unwrap(),
        vec![kept.clone()]
    );
    assert_eq!(
        next_singleton_nonce(&restarted).await,
        3,
        "nonces 1 and 2 belong to the kept batch"
    );

    // The first nonce is proved consumed: the batch is settled and leaves the store.
    set_stored_nonce(&restarted, 1, 43).await;
    let settled = wallet
        .resolve_pending_batch(OWNER, kept.intent_id)
        .await
        .unwrap();
    assert_eq!(settled.state, PendingBatchState::FirstNonceConsumed);
    assert!(wallet.pending_batches(OWNER).await.unwrap().is_empty());
}

#[tokio::test]
async fn should_keep_the_same_store_and_its_batches_through_a_later_shielded_bind() {
    let directory = tempfile::tempdir().unwrap();
    // A bind checks the seed against the wallet id of the SDK's network.
    let testnet = SdkBuilder::new_mock().with_network(Network::Testnet);
    let (manager, wallet) = scenario(&batch_sdk_from(testnet, 0).await)
        .persisting_to(Arc::new(CapturingPersistence::default()))
        .build()
        .await;
    manager
        .configure_shielded(directory.path().join("shielded.sqlite"))
        .await
        .unwrap();
    let before = wallet.pending_batch_store().unwrap();
    let kept = keep_two_mints(&wallet).await;

    let coordinator = manager.shielded_coordinator().await.unwrap();
    wallet
        .bind_shielded(&SEED, &[0], &coordinator)
        .await
        .unwrap();

    assert!(wallet.is_shielded_bound().await);
    assert!(Arc::ptr_eq(&wallet.pending_batch_store().unwrap(), &before));
    assert_eq!(wallet.pending_batches(OWNER).await.unwrap(), vec![kept]);
}

#[tokio::test]
async fn should_refuse_a_bind_on_a_coordinator_other_than_the_configured_one() {
    let directory = tempfile::tempdir().unwrap();
    let sdk = batch_sdk(0).await;
    let (manager, wallet) = scenario(&sdk).build().await;
    manager
        .configure_shielded(directory.path().join("shielded.sqlite"))
        .await
        .unwrap();
    let kept = keep_two_mints(&wallet).await;
    let other_path = directory.path().join("other.sqlite");
    let other = Arc::new(NetworkShieldedCoordinator::new(
        Arc::new(sdk.clone()),
        sdk.network,
        other_path.clone(),
        FileBackedShieldedStore::open_path(&other_path, 100).unwrap(),
    ));

    // Bound there, the wallet would read the other store and lose sight of the kept batch.
    let refused = wallet.bind_shielded(&SEED, &[0], &other).await.unwrap_err();

    assert!(
        matches!(&refused, PlatformWalletError::InvalidParameter(message)
            if message.contains("configured another shielded coordinator")),
        "{refused}"
    );
    assert!(!wallet.is_shielded_bound().await);
    assert!(Arc::ptr_eq(
        &wallet.pending_batch_store().unwrap(),
        &configured_store(&manager).await
    ));
    assert_eq!(wallet.pending_batches(OWNER).await.unwrap(), vec![kept]);
}

#[tokio::test]
async fn should_not_keep_the_configured_store_open_once_its_manager_is_dropped() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("shielded.sqlite");
    let (manager, wallet) = scenario(&batch_sdk(0).await).build().await;
    manager.configure_shielded(&path).await.unwrap();
    let store = Arc::downgrade(&wallet.pending_batch_store().unwrap());
    assert!(store.upgrade().is_some());
    assert!(
        FileBackedShieldedStore::open_path(&path, 100).is_err(),
        "the file is open in the manager's store"
    );

    // The wallet handle outlives its manager and holds the store only weakly.
    close(manager, store).await;

    assert!(no_store(&wallet));
    assert!(matches!(
        wallet.pending_batches(OWNER).await,
        Err(PlatformWalletError::PendingBatchStoreUnavailable)
    ));
    reopen(&path);
}

/// The database file is free for another store once the one over it closed.
fn reopen(path: &Path) {
    FileBackedShieldedStore::open_path(path, 100).expect("the file is not kept open");
}
