//! The store `PlatformWalletManager::configure_shielded` opens is the batch store of every
//! wallet of that manager, with no shielded binding.

use super::*;
use crate::changeset::PlatformWalletPersistence;
use crate::test_support::scenario::WalletScenario;
use crate::wallet::identity::network::ConfiguredBatchStore;
use crate::wallet::shielded::viewing_key_bind_tests::CapturingPersistence;
use crate::wallet::shielded::{FileBackedShieldedStore, NetworkShieldedCoordinator};
use crate::PlatformWalletManager;
use dashcore::Network;
use std::path::Path;
use std::sync::atomic::AtomicBool;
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

#[tokio::test]
async fn should_reach_the_configured_store_while_a_caller_keeps_it_after_the_manager_is_dropped() {
    let directory = tempfile::tempdir().unwrap();
    let (manager, wallet) = scenario(&batch_sdk(0).await).build().await;
    manager
        .configure_shielded(directory.path().join("shielded.sqlite"))
        .await
        .unwrap();
    let kept = wallet.pending_batch_store().unwrap();

    drop(manager);
    tokio::time::timeout(Duration::from_secs(30), async {
        while Arc::strong_count(&kept) > 1 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the manager's side releases the store");

    // The caller is the store's last owner: the wallet reaches it until the caller lets go.
    assert!(Arc::ptr_eq(&wallet.pending_batch_store().unwrap(), &kept));
    drop(kept);
    assert!(no_store(&wallet));
}

/// A durable store whose read of its unresolved batches waits until released: it holds open
/// the wait of `set_pending_batch_store` between its check of the store it replaces and the
/// attachment.
struct HeldStore {
    inner: DurableStore,
    held: AtomicBool,
    entered: AtomicBool,
    release: tokio::sync::Semaphore,
}

impl HeldStore {
    fn held() -> Arc<Self> {
        Arc::new(Self {
            inner: DurableStore::default(),
            held: AtomicBool::new(true),
            entered: AtomicBool::new(false),
            release: tokio::sync::Semaphore::new(0),
        })
    }

    async fn entered(&self) {
        eventually(|| self.entered.load(Ordering::SeqCst).then_some(())).await
    }

    fn release(&self) {
        self.held.store(false, Ordering::SeqCst);
        self.release.add_permits(64);
    }
}

#[async_trait]
impl PendingBatchStore for HeldStore {
    fn is_durable(&self) -> bool {
        true
    }

    fn supports_pool_deposits(&self) -> bool {
        false
    }

    async fn unresolved_batches(&self) -> Result<Vec<PendingBatch>, PlatformWalletError> {
        if self.held.load(Ordering::SeqCst) {
            self.entered.store(true, Ordering::SeqCst);
            let _released = self.release.acquire().await.unwrap();
        }
        self.inner.unresolved_batches().await
    }

    async fn store_pending_batch(&self, batch: &PendingBatch) -> Result<(), PlatformWalletError> {
        self.inner.store_pending_batch(batch).await
    }

    async fn set_refused_on_arrival(
        &self,
        intent_id: [u8; 32],
        refused_on_arrival: bool,
    ) -> Result<bool, PlatformWalletError> {
        self.inner
            .set_refused_on_arrival(intent_id, refused_on_arrival)
            .await
    }

    async fn pending_batches(
        &self,
        wallet_id: crate::wallet::platform_wallet::WalletId,
        identity_id: Identifier,
    ) -> Result<Vec<PendingBatch>, PlatformWalletError> {
        self.inner.pending_batches(wallet_id, identity_id).await
    }

    async fn store_signed_batch(
        &self,
        batch: &PendingBatch,
        transitions: &[&dpp::state_transition::StateTransition],
    ) -> Result<(), PlatformWalletError> {
        self.inner.store_signed_batch(batch, transitions).await
    }
}

/// Wait until `ready` gives a value.
async fn eventually<T>(ready: impl Fn() -> Option<T>) -> T {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Some(value) = ready() {
                return value;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the awaited state is reached")
}

/// Start attaching `custom` to `wallet` and return once the attachment has found the wallet
/// with no store and waits on its own read of `custom`.
async fn attach_until_held(
    wallet: &Arc<PlatformWallet>,
    custom: &Arc<HeldStore>,
) -> tokio::task::JoinHandle<Result<(), PlatformWalletError>> {
    assert!(no_store(wallet));
    let attach = {
        let wallet = Arc::clone(wallet);
        let custom: Arc<dyn PendingBatchStore> = custom.clone();
        tokio::spawn(async move { wallet.set_pending_batch_store(custom).await })
    };
    custom.entered().await;
    attach
}

/// Start configuring `manager` and return the store once `wallet` reads it.
async fn configure_until_visible<P: PlatformWalletPersistence + 'static>(
    manager: &Arc<PlatformWalletManager<P>>,
    wallet: &PlatformWallet,
    path: &Path,
) -> (
    tokio::task::JoinHandle<Result<(), PlatformWalletError>>,
    Arc<dyn PendingBatchStore>,
) {
    let configure = {
        let manager = Arc::clone(manager);
        let path = path.to_path_buf();
        tokio::spawn(async move { manager.configure_shielded(path).await })
    };
    let configured = eventually(|| wallet.pending_batch_store().ok()).await;
    (configure, configured)
}

#[tokio::test]
async fn should_keep_no_batch_in_a_store_configured_while_another_was_being_attached() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("shielded.sqlite");
    let (manager, wallet) = scenario(&batch_sdk(0).await).build().await;
    let custom = HeldStore::held();
    let attach = attach_until_held(&wallet, &custom).await;
    let (configure, configured) = configure_until_visible(&manager, &wallet, &path).await;

    // A batch signed into the configured store while the attachment still waits.
    let prepare = wallet.identity().prepare_batch(
        &OWNER,
        two_mints(),
        &TestSigner,
        Default::default(),
        &*configured,
    );
    tokio::pin!(prepare);
    assert!(
        tokio::time::timeout(Duration::from_millis(200), &mut prepare)
            .await
            .is_err(),
        "the attachment holds the wallet's batch writes until it ends"
    );

    custom.release();
    attach.await.unwrap().unwrap();
    configure.await.unwrap().unwrap();
    let refused = prepare
        .await
        .err()
        .expect("the configured store keeps no batch of a wallet with an attached store");

    assert!(matches!(refused, WalletBatchError::NotStored { .. }));
    assert!(configured.unresolved_batches().await.unwrap().is_empty());
    let attached: Arc<dyn PendingBatchStore> = custom.clone();
    assert!(Arc::ptr_eq(
        &wallet.pending_batch_store().unwrap(),
        &attached
    ));
    assert!(custom.unresolved_batches().await.unwrap().is_empty());
}

#[tokio::test]
async fn should_not_attach_over_a_store_configured_meanwhile_that_keeps_the_wallets_batches() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("shielded.sqlite");
    let (manager, wallet) = scenario(&batch_sdk(0).await).build().await;
    manager.configure_shielded(&path).await.unwrap();
    let kept = keep_two_mints(&wallet).await;
    let store = Arc::downgrade(&wallet.pending_batch_store().unwrap());
    drop(wallet);
    close(manager, store).await;

    // A restart. The attachment starts before the manager has configured the store that keeps
    // the wallet's batch, and the manager configures it while the attachment waits.
    let (manager, wallet) = scenario(&batch_sdk(0).await).build().await;
    let custom = HeldStore::held();
    let attach = attach_until_held(&wallet, &custom).await;
    let (configure, configured) = configure_until_visible(&manager, &wallet, &path).await;

    custom.release();
    let refused = attach.await.unwrap().unwrap_err();
    configure.await.unwrap().unwrap();

    assert!(
        matches!(&refused, PlatformWalletError::InvalidParameter(message)
            if message.contains("still keeps unresolved batches")),
        "{refused}"
    );
    assert!(Arc::ptr_eq(
        &wallet.pending_batch_store().unwrap(),
        &configured
    ));
    assert_eq!(wallet.pending_batches(OWNER).await.unwrap(), vec![kept]);
}

#[tokio::test]
async fn should_refuse_to_configure_while_a_wallet_is_bound_on_another_coordinator() {
    let directory = tempfile::tempdir().unwrap();
    let testnet = SdkBuilder::new_mock().with_network(Network::Testnet);
    let sdk = batch_sdk_from(testnet, 0).await;
    let (manager, wallet) = scenario(&sdk)
        .persisting_to(Arc::new(CapturingPersistence::default()))
        .build()
        .await;
    let other_path = directory.path().join("other.sqlite");
    let other = Arc::new(NetworkShieldedCoordinator::new(
        Arc::new(sdk.clone()),
        sdk.network,
        other_path.clone(),
        FileBackedShieldedStore::open_path(&other_path, 100).unwrap(),
    ));
    wallet.bind_shielded(&SEED, &[0], &other).await.unwrap();
    let bound: Arc<dyn PendingBatchStore> = other.store().clone();
    let path = directory.path().join("shielded.sqlite");

    let refused = manager.configure_shielded(&path).await.unwrap_err();

    assert!(
        matches!(&refused, PlatformWalletError::InvalidParameter(message)
            if message.contains("bound on another shielded coordinator")),
        "{refused}"
    );
    // Nothing of the refused configuration is left: no coordinator, no opened file, and the
    // wallet keeps the store it is bound on and can bind there again.
    assert!(manager.shielded_coordinator().await.is_none());
    assert!(!path.exists());
    assert!(Arc::ptr_eq(&wallet.pending_batch_store().unwrap(), &bound));
    wallet.bind_shielded(&SEED, &[0], &other).await.unwrap();

    // Once that coordinator is gone the manager configures, and the wallet reads its store.
    drop((bound, other));
    manager.configure_shielded(&path).await.unwrap();
    assert!(Arc::ptr_eq(
        &wallet.pending_batch_store().unwrap(),
        &configured_store(&manager).await
    ));
}

/// A bind that passed its coordinator check before the configuration began: the configuration
/// waits for it under the wallet's configuration lock and then finds the wallet bound.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn should_refuse_to_configure_once_a_bind_on_another_coordinator_in_flight_has_ended() {
    let directory = tempfile::tempdir().unwrap();
    let testnet = SdkBuilder::new_mock().with_network(Network::Testnet);
    let sdk = batch_sdk_from(testnet, 0).await;
    let persistence = Arc::new(CapturingPersistence::default());
    let (manager, wallet) = scenario(&sdk)
        .persisting_to(Arc::clone(&persistence))
        .build()
        .await;
    let other_path = directory.path().join("other.sqlite");
    let other = Arc::new(NetworkShieldedCoordinator::new(
        Arc::new(sdk.clone()),
        sdk.network,
        other_path.clone(),
        FileBackedShieldedStore::open_path(&other_path, 100).unwrap(),
    ));
    let path = directory.path().join("shielded.sqlite");

    // The bind has checked its coordinator and holds the wallet's configuration lock while its
    // load of the wallet's saved state is held open: nothing is installed yet.
    let release = persistence.gate_next_load();
    let bind = {
        let (wallet, other) = (Arc::clone(&wallet), Arc::clone(&other));
        tokio::spawn(async move { wallet.bind_shielded(&SEED, &[0], &other).await })
    };
    persistence.gated_load_entered().await;
    assert!(!wallet.is_shielded_bound().await);

    let mut configure = {
        let (manager, path) = (Arc::clone(&manager), path.clone());
        tokio::spawn(async move { manager.configure_shielded(path).await })
    };
    assert!(
        tokio::time::timeout(Duration::from_millis(300), &mut configure)
            .await
            .is_err(),
        "the configuration waits for the bind in flight"
    );
    assert!(no_store(&wallet), "no configured store is published");
    assert!(!path.exists());

    release.send(()).unwrap();
    bind.await.unwrap().unwrap();
    let refused = configure.await.unwrap().unwrap_err();

    assert!(
        matches!(&refused, PlatformWalletError::InvalidParameter(message)
            if message.contains("bound on another shielded coordinator")),
        "{refused}"
    );
    assert!(manager.shielded_coordinator().await.is_none());
    assert!(!path.exists());
    let bound: Arc<dyn PendingBatchStore> = other.store().clone();
    assert!(Arc::ptr_eq(&wallet.pending_batch_store().unwrap(), &bound));
}

#[test]
fn should_refuse_every_bind_while_a_configuration_runs_and_only_other_stores_after_it() {
    let cell = ConfiguredBatchStore::default();
    let store: Arc<dyn PendingBatchStore> = Arc::new(DurableStore::default());
    let other: Arc<dyn PendingBatchStore> = Arc::new(DurableStore::default());

    let claim = cell.claim();
    assert!(cell.admit_bind_on(Arc::as_ptr(&store)).is_err());
    assert!(cell.get().is_none(), "no wallet reads a store yet");
    // A configuration given up leaves the manager as it was.
    drop(claim);
    assert!(cell.admit_bind_on(Arc::as_ptr(&other)).is_ok());

    cell.claim().publish(&store);
    assert!(Arc::ptr_eq(&cell.get().unwrap(), &store));
    assert!(cell.admit_bind_on(Arc::as_ptr(&store)).is_ok());
    assert!(cell.admit_bind_on(Arc::as_ptr(&other)).is_err());
    // A configured store that has closed refuses nothing.
    drop(store);
    assert!(cell.get().is_none());
    assert!(cell.admit_bind_on(Arc::as_ptr(&other)).is_ok());
}

/// The database file is free for another store once the one over it closed.
fn reopen(path: &Path) {
    FileBackedShieldedStore::open_path(path, 100).expect("the file is not kept open");
}
