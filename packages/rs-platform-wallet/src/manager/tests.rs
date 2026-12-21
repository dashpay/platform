use super::*;
use crate::test_support::{prelude::*, test_platform_wallet_manager};
use key_wallet::wallet::balance::WalletCoreBalance;

use crate::test_support::NoopTestPersister;
use std::sync::OnceLock;

use dash_async::WorkerStatus;

#[cfg(feature = "shielded")]
use crate::manager::shielded_sync::PausePoint;
#[cfg(feature = "shielded")]
use crate::wallet::shielded::store::ShieldedStore;
#[cfg(feature = "shielded")]
use crate::wallet::shielded::FileBackedShieldedStore;
use crate::{
    changeset::{flush_ledger::FlushLedgers, FlushLedger},
    events::EventHandler,
};

/// Records the highest `synced_height` any `store()` carried, into state held OUTSIDE the persister
/// — so a test can read the outcome after the persister itself has been released.
struct WatermarkPersister {
    highest_synced_height: Arc<std::sync::atomic::AtomicU32>,
}

impl PlatformWalletPersistence for WatermarkPersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if let Some(height) = changeset.core.as_ref().and_then(|core| core.synced_height) {
            self.highest_synced_height
                .fetch_max(height, std::sync::atomic::Ordering::SeqCst);
        }
        Ok(())
    }
    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

struct NoopEventHandler;
impl EventHandler for NoopEventHandler {}
impl PlatformEventHandler for NoopEventHandler {}

/// A buffering backend whose flush fails for good, dropping its buffer.
struct FatalFlushPersister;

impl PlatformWalletPersistence for FatalFlushPersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        Ok(())
    }
    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Err(PersistenceError::backend("the database is corrupt"))
    }
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_count_its_backfill_flush_in_the_wallet_ids_flush_ledger() {
    use crate::wallet::persister::{NotDurable, WalletPersister};

    let persister = Arc::new(FatalFlushPersister);
    let mgr = PlatformWalletManager::new(
        fixtures::mock_sdk(),
        Arc::clone(&persister),
        Arc::new(NoopEventHandler) as Arc<dyn PlatformEventHandler>,
    );
    let wallet_id: WalletId = [7; 32];
    let earlier = WalletPersister::new(
        wallet_id,
        Arc::clone(&persister) as Arc<dyn PlatformWalletPersistence>,
    );
    assert!(!earlier.buffered_writes_lost());

    let mut cursors = mgr.durable_cursors.lock().await;
    let settled = mgr.settle_published_backfill(
        &mut cursors,
        wallet_id,
        DashPayBackfillRecord::default(),
        true,
        5,
        5,
    );
    assert!(settled.is_err());

    assert!(earlier.buffered_writes_lost());
    assert_matches!(earlier.flush_durably(), Err(NotDurable::Lost));
    let later = WalletPersister::new(
        wallet_id,
        Arc::clone(&persister) as Arc<dyn PlatformWalletPersistence>,
    );
    assert!(!later.buffered_writes_lost());
}

/// A buffering backend whose every store is taken at once by a flush of another handle of the
/// wallet id, as one from another thread would take it before the storer's own flush. That flush
/// fails, for good or keeping what it took, and the storer's own then succeeds over a buffer that
/// does not hold the record.
struct OvertakenPersister {
    ledger: OnceLock<Arc<FlushLedger>>,
    for_good: bool,
}

/// A buffering backend whose flush fails keeping what it took.
struct TransientFlushPersister;

impl PlatformWalletPersistence for TransientFlushPersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        Ok(())
    }
    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Err(PersistenceError::backend_with_kind(
            PersistenceErrorKind::Transient,
            "the database is locked",
        ))
    }
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

impl PlatformWalletPersistence for OvertakenPersister {
    fn store(
        &self,
        wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if let Some(ledger) = self.ledger.get() {
            let overtaking = if self.for_good {
                ledger.flush(&FatalFlushPersister, wallet_id)
            } else {
                ledger.flush(&TransientFlushPersister, wallet_id)
            };
            assert!(overtaking.is_err());
        }
        Ok(())
    }
    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

#[tokio::test]
async fn should_not_publish_over_a_backfill_record_another_flush_took() {
    for for_good in [true, false] {
        let persister = Arc::new(OvertakenPersister {
            ledger: OnceLock::new(),
            for_good,
        });
        let mgr = PlatformWalletManager::new(
            fixtures::mock_sdk(),
            Arc::clone(&persister),
            Arc::new(NoopEventHandler) as Arc<dyn PlatformEventHandler>,
        );
        let wallet_id: WalletId = [7; 32];
        persister
            .ledger
            .set(
                FlushLedgers::of_backend(
                    &(Arc::clone(&persister) as Arc<dyn PlatformWalletPersistence>),
                )
                .of(wallet_id),
            )
            .unwrap();

        let mut cursors = mgr.durable_cursors.lock().await;
        let settled = mgr.settle_published_backfill(
            &mut cursors,
            wallet_id,
            DashPayBackfillRecord::default(),
            true,
            5,
            5,
        );

        match settled {
            Err(PlatformWalletError::PersisterFlush(error)) => {
                assert_eq!(error.is_transient(), !for_good)
            }
            other => panic!("the wallet is not published, got {other:?}"),
        }
    }
}

fn make_manager() -> Arc<PlatformWalletManager<NoopTestPersister>> {
    let sdk = fixtures::mock_sdk();
    Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::new(NoopTestPersister),
        Arc::new(NoopEventHandler) as Arc<dyn PlatformEventHandler>,
    ))
}

#[tokio::test]
async fn constructor_wires_spend_observation_into_the_event_fanout() {
    let mgr = make_manager();

    let (wallet_manager, wallet_id, generation, _signer) =
        crate::test_support::funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let spv = Arc::new(SpvRuntime::new(
        Arc::clone(&wallet_manager),
        Arc::new(PlatformEventManager::new(Vec::new())),
    ));
    let wallet = Arc::new(PlatformWallet::new(
        fixtures::mock_sdk(),
        wallet_id,
        wallet_manager,
        Arc::clone(&generation),
        Arc::new(Notify::new()),
        Arc::new(NoopTestPersister) as Arc<dyn PlatformWalletPersistence>,
        Arc::new(crate::broadcaster::SpvBroadcaster::new(spv)),
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        crate::changeset::DurableCursors::default(),
    ));
    mgr.wallets.rcu(|wallets| {
        let mut next = BTreeMap::clone(wallets);
        next.insert(wallet_id, Arc::clone(&wallet));
        next
    });

    let tx = fixtures::transaction(
        2,
        vec![dashcore::TxIn {
            previous_output: dashcore::OutPoint {
                txid: dashcore::Txid::from_slice(&[9u8; 32]).unwrap(),
                vout: 0,
            },
            script_sig: dashcore::ScriptBuf::new(),
            sequence: 0xffff_ffff,
            witness: dashcore::Witness::new(),
        }],
        Vec::new(),
    );
    generation.pin_in_broadcast(&tx).settle_pending_spend();
    assert!(generation.in_broadcast_conflict(&tx).is_some());

    mgr.event_manager
        .on_wallet_event(&crate::test_support::observed_spend_event(wallet_id, &tx));

    assert!(generation.in_broadcast_conflict(&tx).is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_joins_started_coordinators_and_is_idempotent() {
    let mgr = make_manager();
    Arc::clone(&mgr.identity_sync_manager).start();
    Arc::clone(&mgr.platform_address_sync_manager).start();
    Arc::clone(&mgr.dashpay_sync_manager).start();
    Arc::clone(&mgr.dpns_sync_manager).start();
    #[cfg(feature = "shielded")]
    Arc::clone(&mgr.shielded_sync_manager).start();

    let report = mgr.shutdown().await;
    assert!(report.all_clean(), "clean shutdown: {report:?}");
    for worker in [
        WalletWorker::IdentitySync,
        WalletWorker::PlatformAddressSync,
        WalletWorker::DashPaySync,
        WalletWorker::DpnsSync,
        #[cfg(feature = "shielded")]
        WalletWorker::ShieldedSync,
        WalletWorker::StateTransitionWatch,
    ] {
        assert_eq!(report.per_worker.get(&worker), Some(&WorkerStatus::Ok));
    }
    for worker in [
        WalletWorker::Spv,
        WalletWorker::DashPayPayments,
        WalletWorker::EventAdapter,
    ] {
        assert!(
            report
                .per_worker
                .get(&worker)
                .is_some_and(WorkerStatus::is_clean),
            "{worker:?} must be present and clean in the report: {report:?}"
        );
    }

    let again = mgr.shutdown().await;
    assert!(again.all_clean(), "idempotent shutdown: {again:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_joined_shutdown_commits_the_watermarks_a_live_manager_buffered() {
    use key_wallet_manager::WalletInterface;

    const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
         abandon abandon abandon abandon abandon about";
    const TIP: u32 = 64;

    let highest_synced_height = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let persister = Arc::new(WatermarkPersister {
        highest_synced_height: Arc::clone(&highest_synced_height),
    });
    let sdk = fixtures::mock_sdk();
    let manager = PlatformWalletManager::new(
        sdk,
        persister,
        Arc::new(NoopEventHandler) as Arc<dyn PlatformEventHandler>,
    );

    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let wallet_id = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .unwrap()
        .wallet_id();

    {
        let mut wallet_manager = manager.wallet_manager.write().await;
        for height in 1..=TIP {
            wallet_manager.update_wallet_synced_height(&wallet_id, height);
        }
    }

    let report = manager.shutdown().await;
    assert_eq!(
        report.per_worker.get(&WalletWorker::EventAdapter),
        Some(&WorkerStatus::Ok)
    );
    assert_eq!(
        highest_synced_height.load(std::sync::atomic::Ordering::SeqCst),
        TIP
    );
}

#[tokio::test(start_paused = true)]
async fn reset_platform_address_state_fails_closed_on_a_wedged_pass() {
    let mgr = make_manager();

    assert!(mgr.platform_address_sync().wedge_sync_slot_for_test());

    let error = tokio::time::timeout(
        Duration::from_secs(30),
        mgr.reset_platform_address_sync_state(),
    )
    .await
    .expect("the reset must be bounded by the drain budget, not hang")
    .unwrap_err();
    assert_matches!(
        error,
        crate::error::PlatformWalletError::ShutdownIncomplete(_)
    );

    assert!(!mgr.registry.is_clearing(WalletWorker::PlatformAddressSync));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_drain_keeps_gate_closed_across_another_holders_drop() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let gate = Arc::new(QuiesceGate::default());
    let is_syncing = Arc::new(AtomicBool::new(false));

    let guard_a = drain_pass(&gate, &is_syncing, || {}, Duration::from_secs(1))
        .await
        .unwrap();

    is_syncing.store(true, Ordering::Release);
    let gate_b = Arc::clone(&gate);
    let is_syncing_b = Arc::clone(&is_syncing);
    let (b_drained_tx, b_drained_rx) = tokio::sync::oneshot::channel::<bool>();
    let (b_release_tx, b_release_rx) = tokio::sync::oneshot::channel::<()>();
    let b = tokio::spawn(async move {
        let guard = drain_pass(&gate_b, &is_syncing_b, || {}, Duration::from_secs(5)).await;
        let _ = b_drained_tx.send(guard.is_some());
        let _ = b_release_rx.await;
        drop(guard);
    });
    tokio::time::sleep(Duration::from_millis(50)).await;

    drop(guard_a);
    assert!(gate.is_closed());

    is_syncing.store(false, Ordering::Release);
    let b_drained = tokio::time::timeout(Duration::from_secs(2), b_drained_rx)
        .await
        .unwrap()
        .unwrap();
    assert!(b_drained);
    assert!(gate.is_closed());

    b_release_tx.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(2), b)
        .await
        .unwrap()
        .unwrap();
    assert!(!gate.is_closed());
}

#[tokio::test(start_paused = true)]
async fn timed_out_drain_latches_gate_closed_until_a_successful_drain() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let gate = QuiesceGate::default();
    let is_syncing = AtomicBool::new(true);

    assert!(
        drain_pass(&gate, &is_syncing, || {}, Duration::from_millis(50))
            .await
            .is_none()
    );
    assert!(gate.is_closed());

    is_syncing.store(false, Ordering::Release);
    let guard = drain_pass(&gate, &is_syncing, || {}, Duration::from_millis(50))
        .await
        .unwrap();
    assert!(gate.is_closed());
    drop(guard);
    assert!(!gate.is_closed());
}

#[tokio::test(start_paused = true)]
async fn clear_latch_if_drained_keeps_latch_while_pass_in_flight_and_clears_it_after() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let gate = QuiesceGate::default();
    let is_syncing = AtomicBool::new(true);

    assert!(
        drain_pass(&gate, &is_syncing, || {}, Duration::from_millis(50))
            .await
            .is_none()
    );
    assert!(gate.is_closed());

    assert!(!gate.clear_latch_if_drained(&is_syncing));
    assert!(gate.is_closed());

    is_syncing.store(false, Ordering::Release);
    assert!(gate.clear_latch_if_drained(&is_syncing));
    assert!(!gate.is_closed());

    assert!(gate.clear_latch_if_drained(&is_syncing));
    assert!(!gate.is_closed());

    is_syncing.store(true, Ordering::Release);
    assert!(
        drain_pass(&gate, &is_syncing, || {}, Duration::from_millis(50))
            .await
            .is_none()
    );
    is_syncing.store(false, Ordering::Release);
    let hold = gate.hold();
    assert!(gate.clear_latch_if_drained(&is_syncing));
    assert!(gate.is_closed());
    drop(hold);
    assert!(!gate.is_closed());

    gate.seal();
    assert!(gate.clear_latch_if_drained(&is_syncing));
    assert!(gate.is_closed());
}

#[test]
fn sync_slot_guard_clears_flag_on_panic_unwind() {
    let flag = std::sync::atomic::AtomicBool::new(true);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _slot = SyncSlotGuard(&flag);
        panic!("pass body panicked");
    }));
    assert!(result.is_err());
    assert!(!flag.load(std::sync::atomic::Ordering::Acquire));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn balance_snapshot_survives_wallets_map_write_contention() {
    use crate::wallet::core::BalanceUpdateHandler;

    let (manager, wallet_id) = test_platform_wallet_manager().await;
    let wallet = manager.registered_wallet(&wallet_id).await;

    let handler = BalanceUpdateHandler::new(&manager.wallets);

    let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let wallets_for_writer = Arc::clone(&manager.wallets);
    let writer = std::thread::spawn(move || {
        // `rcu` re-runs its closure if the compare-and-swap loses, so the
        // release must be waited on ONCE: a second `recv()` would block
        // forever on a channel the test only sends to once, and
        // `writer.join()` below would hang the suite instead of failing
        // it. Nothing else writes this map today, so the retry is latent
        // — which is exactly why it must not be able to wedge the test.
        let mut parked = false;
        wallets_for_writer.rcu(|current| {
            if !parked {
                parked = true;
                let _ = entered_tx.send(());
                let _ = release_rx.recv();
            }
            Arc::clone(current)
        });
    });
    entered_rx.recv().unwrap();

    let corrected = WalletCoreBalance::new(1_234, 0, 0, 0);
    handler.on_wallet_event(&crate::events::WalletEvent::BlockProcessed {
        wallet_id,
        height: 1_000,
        chain_lock: None,
        inserted: vec![],
        updated: vec![],
        matured: vec![],
        balance: corrected,
        account_balances: BTreeMap::new(),
        addresses_derived: vec![],
        locked_outpoints: vec![],
    });

    assert_eq!(wallet.balance().confirmed(), corrected.confirmed());

    release_tx.send(()).unwrap();
    writer.join().unwrap();
}

#[cfg(feature = "shielded")]
const REFUSAL_WAIT: Duration = Duration::from_secs(10);

#[cfg(feature = "shielded")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_refuse_a_shielded_clear_and_keep_the_sync_loop_while_an_operation_is_admitted() {
    let manager = make_manager();
    let dir = tempfile::tempdir().unwrap();
    manager
        .configure_shielded(dir.path().join("tree.sqlite"))
        .await
        .unwrap();
    let coordinator = manager.shielded_coordinator().await.unwrap();
    coordinator
        .store()
        .write()
        .await
        .append_commitment(&[7u8; 32], true)
        .unwrap();
    manager.shielded_sync_arc().start();
    assert!(manager.shielded_sync().is_running());

    let operation = coordinator.operation_guard().await;
    let refused = tokio::time::timeout(REFUSAL_WAIT, manager.clear_shielded())
        .await
        .expect("a refused Clear returns without waiting for the operation");
    assert_matches!(
        refused,
        Err(PlatformWalletError::ShieldedOperationInProgress)
    );
    assert!(manager.shielded_sync().is_running());
    assert_eq!(coordinator.store().read().await.tree_size().unwrap(), 1);

    drop(operation);
    manager.clear_shielded().await.unwrap();
    assert!(!manager.shielded_sync().is_running());
    assert_eq!(coordinator.store().read().await.tree_size().unwrap(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_deliver_a_balance_event_through_the_manager_fanout_to_a_live_wallet() {
    let (manager, wallet_id) = test_platform_wallet_manager().await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    assert_ne!(wallet.balance().confirmed(), 4_321);

    let snapshot = WalletCoreBalance::new(4_321, 0, 0, 0);
    manager
        .event_manager
        .on_wallet_event(&crate::events::WalletEvent::BlockProcessed {
            wallet_id,
            height: 1_000,
            chain_lock: None,
            inserted: vec![],
            updated: vec![],
            matured: vec![],
            balance: snapshot,
            account_balances: BTreeMap::new(),
            addresses_derived: vec![],
            locked_outpoints: vec![],
        });

    assert_eq!(wallet.balance().confirmed(), snapshot.confirmed());
}

#[tokio::test]
async fn should_rejoin_the_adapter_after_a_cancelled_shutdown() {
    let (release, blocked) = tokio::sync::oneshot::channel();
    let mut slot = Some(tokio::spawn(async move { blocked.await.unwrap() }));
    let worker = WalletWorker::EventAdapter;
    {
        let mut drain = Box::pin(join_worker(&mut slot, EVENT_ADAPTER_JOIN_BUDGET, worker));
        assert!(futures::poll!(drain.as_mut()).is_pending());
    }
    assert!(slot.is_some());
    release.send(()).unwrap();
    assert_matches!(
        join_worker(&mut slot, EVENT_ADAPTER_JOIN_BUDGET, worker).await,
        WorkerStatus::Ok
    );
    assert!(slot.is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropping_the_manager_does_not_abort_the_adapter_task() {
    let manager = make_manager();

    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
    let sentinel = tokio::spawn(async move {
        let _ = release_rx.await;
        let _ = done_tx.send(());
    });
    manager.event_adapter_join.lock().await.replace(sentinel);

    drop(manager);

    release_tx.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), done_rx)
        .await
        .unwrap()
        .unwrap();
}

/// The rebuild quiesces background shielded sync, but the host must not
/// have to restart it: a loop that was running before keeps running after.
#[cfg(feature = "shielded")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_restart_background_shielded_sync_after_rebuild_when_it_was_running() {
    let mgr = make_manager();
    let dir = tempfile::tempdir().expect("temp dir");
    mgr.configure_shielded(dir.path().join("tree.sqlite"))
        .await
        .expect("configure shielded");
    Arc::clone(&mgr.shielded_sync_manager).start();
    assert!(mgr.shielded_sync_manager.is_running());

    mgr.rebuild_shielded_tree().await.expect("rebuild");

    assert!(
        mgr.shielded_sync_manager.is_running(),
        "rebuild must restart the background loop it stopped"
    );
    assert!(mgr.shutdown().await.all_clean());
}

/// A host that drives shielded sync manually keeps doing so: the rebuild
/// does not start a background loop that was not running.
#[cfg(feature = "shielded")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_leave_background_shielded_sync_stopped_after_rebuild_when_it_was_not_running() {
    let mgr = make_manager();
    let dir = tempfile::tempdir().expect("temp dir");
    mgr.configure_shielded(dir.path().join("tree.sqlite"))
        .await
        .expect("configure shielded");

    mgr.rebuild_shielded_tree().await.expect("rebuild");

    assert!(!mgr.shielded_sync_manager.is_running());
    assert!(mgr.shutdown().await.all_clean());
}

/// A host stop issued while a rebuild is in flight wins: the rebuild must
/// not revive the loop the host just stopped.
#[cfg(feature = "shielded")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_not_restart_background_shielded_sync_stopped_during_rebuild() {
    let mgr = make_manager();
    let dir = tempfile::tempdir().expect("temp dir");
    mgr.configure_shielded(dir.path().join("tree.sqlite"))
        .await
        .expect("configure shielded");
    let coordinator = mgr.shielded_coordinator().await.expect("coordinator");
    Arc::clone(&mgr.shielded_sync_manager).start();

    // Park the rebuild on the store lock, after it has quiesced the loop.
    let store_guard = coordinator.store().write().await;
    let rebuild = tokio::spawn({
        let mgr = Arc::clone(&mgr);
        async move { mgr.rebuild_shielded_tree().await }
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while mgr.shielded_sync_manager.is_running() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("rebuild never quiesced the background loop");

    mgr.shielded_sync_manager.stop();
    drop(store_guard);
    rebuild.await.expect("rebuild task").expect("rebuild");

    assert!(
        !mgr.shielded_sync_manager.is_running(),
        "a stop issued during the rebuild must keep background sync stopped"
    );
    assert!(mgr.shutdown().await.all_clean());
}

/// Polls `condition` until it holds, failing with `what` after 5 s.
#[cfg(feature = "shielded")]
async fn wait_until(condition: impl Fn() -> bool, what: &str) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting until {what}"));
}

/// Starts a rebuild parked on the store lock, after it took the clearing
/// latch; it finishes once the returned guard drops.
#[cfg(feature = "shielded")]
async fn park_rebuild(
    mgr: &Arc<PlatformWalletManager<NoopTestPersister>>,
) -> (
    tokio::sync::OwnedRwLockWriteGuard<FileBackedShieldedStore>,
    JoinHandle<Result<(), PlatformWalletError>>,
) {
    let coordinator = mgr.shielded_coordinator().await.expect("coordinator");
    let store_guard = Arc::clone(coordinator.store()).write_owned().await;
    let rebuild = tokio::spawn({
        let mgr = Arc::clone(mgr);
        async move { mgr.rebuild_shielded_tree().await }
    });
    wait_until(
        || mgr.registry.is_clearing(WalletWorker::ShieldedSync),
        "the rebuild holds the clearing latch",
    )
    .await;
    (store_guard, rebuild)
}

/// A host start that lands while the rebuild holds the clearing latch is
/// refused by the registry at that moment, but must not be lost.
#[cfg(feature = "shielded")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_start_background_shielded_sync_requested_during_rebuild() {
    let mgr = make_manager();
    let dir = tempfile::tempdir().expect("temp dir");
    mgr.configure_shielded(dir.path().join("tree.sqlite"))
        .await
        .expect("configure shielded");
    let (store_guard, rebuild) = park_rebuild(&mgr).await;

    Arc::clone(&mgr.shielded_sync_manager).start();
    drop(store_guard);
    rebuild.await.expect("rebuild task").expect("rebuild");

    assert!(
        mgr.shielded_sync_manager.is_running(),
        "a start requested during the rebuild must leave background sync running"
    );
    assert!(mgr.shutdown().await.all_clean());
}

/// The host's last request during the rebuild decides the end state, in
/// either order.
#[cfg(feature = "shielded")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_apply_the_last_host_request_made_during_rebuild() {
    let mgr = make_manager();
    let sync = &mgr.shielded_sync_manager;
    Arc::clone(sync).start();
    let dir = tempfile::tempdir().expect("temp dir");
    mgr.configure_shielded(dir.path().join("tree.sqlite"))
        .await
        .expect("configure shielded");
    let (store_guard, rebuild) = park_rebuild(&mgr).await;

    assert!(sync.quiesce().await, "host stop");
    Arc::clone(sync).start();
    drop(store_guard);
    rebuild.await.expect("rebuild task").expect("rebuild");

    assert!(sync.is_running(), "stop then start: the start wins");

    let (store_guard, rebuild) = park_rebuild(&mgr).await;
    Arc::clone(sync).start();
    assert!(sync.quiesce().await, "host stop");
    drop(store_guard);
    rebuild.await.expect("rebuild task").expect("rebuild");

    assert!(!sync.is_running(), "start then stop: the stop wins");
    assert!(mgr.shutdown().await.all_clean());
}

/// Holds the shielded pass-cancel lock on its own thread until the
/// returned sender fires, so a `stop` that takes it blocks halfway.
#[cfg(feature = "shielded")]
fn hold_pass_cancel(sync: &Arc<ShieldedSyncManager>) -> std::sync::mpsc::Sender<()> {
    let (locked_tx, locked_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let sync = Arc::clone(sync);
    std::thread::spawn(move || {
        let _held = sync.lock_pass_cancel();
        locked_tx.send(()).expect("test waits for the lock");
        let _ = release_rx.recv();
    });
    locked_rx.recv().expect("lock holder thread");
    release_tx
}

/// A stop still on its way when the rebuild begins must win: the rebuild
/// must not read the loop as running and restart it afterwards.
#[cfg(feature = "shielded")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_not_restart_background_shielded_sync_stopped_as_rebuild_begins() {
    let mgr = make_manager();
    let sync = Arc::clone(&mgr.shielded_sync_manager);
    let dir = tempfile::tempdir().expect("temp dir");
    mgr.configure_shielded(dir.path().join("tree.sqlite"))
        .await
        .expect("configure shielded");
    Arc::clone(&sync).start();
    let release = hold_pass_cancel(&sync);
    let stopper = std::thread::spawn({
        let sync = Arc::clone(&sync);
        move || sync.stop()
    });
    wait_until(|| sync.host_request_in_flight(), "the stop is under way").await;

    let rebuild = tokio::spawn({
        let mgr = Arc::clone(&mgr);
        async move { mgr.rebuild_shielded_tree().await }
    });
    // The rebuild snapshots the loop right after taking this lock.
    wait_until(
        || mgr.shielded_rebuild_lock.try_lock().is_err(),
        "the rebuild has begun",
    )
    .await;
    release.send(()).expect("lock holder");
    stopper.join().expect("stop");
    rebuild.await.expect("rebuild task").expect("rebuild");

    assert!(
        !sync.is_running(),
        "a stop issued as the rebuild began must keep background sync stopped"
    );
    assert!(mgr.shutdown().await.all_clean());
}

/// The reset took effect but the loop's thread could not be spawned: the
/// host must learn that sync did not restart instead of getting `Ok`.
#[cfg(feature = "shielded")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_report_a_restart_whose_thread_could_not_be_spawned() {
    let mgr = make_manager();
    let dir = tempfile::tempdir().expect("temp dir");
    mgr.configure_shielded(dir.path().join("tree.sqlite"))
        .await
        .expect("configure shielded");
    let sync = &mgr.shielded_sync_manager;
    Arc::clone(sync).start();
    sync.fail_next_spawn
        .store(true, std::sync::atomic::Ordering::Release);

    let result = mgr.rebuild_shielded_tree().await;

    assert!(
        matches!(
            result,
            Err(PlatformWalletError::ShieldedSyncRestartFailed(_))
        ),
        "the restart spawned no thread: {result:?}"
    );
    assert!(!sync.is_running());
    assert!(mgr.shutdown().await.all_clean());
}

/// Fails if the gate keeps barring passes. The loop's own first pass may
/// hold the slot, making `sync_now` skip, so this waits for either to stamp.
#[cfg(feature = "shielded")]
async fn assert_a_shielded_pass_completes(sync: &ShieldedSyncManager) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while sync.last_sync_unix_seconds().is_none() {
            sync.sync_now(true).await;
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("no shielded pass completed: the gate still bars them");
}

/// A rebuild whose quiesce times out restarts the loop with admission
/// open: once the wedged pass ends, passes run again, so `is_running()`
/// reporting true is not a loop whose every pass bails.
#[cfg(feature = "shielded")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_admit_passes_after_restart_when_rebuild_quiesce_times_out() {
    let mgr = make_manager();
    let dir = tempfile::tempdir().expect("temp dir");
    mgr.configure_shielded(dir.path().join("tree.sqlite"))
        .await
        .expect("configure shielded");
    let wedged = mgr.shielded_sync_manager.hold_sync_slot();
    Arc::clone(&mgr.shielded_sync_manager).start();

    let result = mgr
        .rebuild_shielded_tree_within(Duration::from_millis(50))
        .await;

    assert!(
        matches!(result, Err(PlatformWalletError::ShutdownIncomplete(_))),
        "the wedged pass must time the quiesce out: {result:?}"
    );
    assert!(mgr.shielded_sync_manager.is_running());
    drop(wedged);
    assert_a_shielded_pass_completes(&mgr.shielded_sync_manager).await;
    assert!(mgr.shutdown().await.all_clean());
}

/// A failed rebuild restores the loop too, so a retrying host still finds
/// background sync in the state it left it.
#[cfg(feature = "shielded")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_restart_background_shielded_sync_when_rebuild_fails() {
    let mgr = make_manager();
    Arc::clone(&mgr.shielded_sync_manager).start();

    let result = mgr.rebuild_shielded_tree().await;

    assert!(
        matches!(result, Err(PlatformWalletError::ShieldedStoreError(_))),
        "no coordinator is configured: {result:?}"
    );
    assert!(
        mgr.shielded_sync_manager.is_running(),
        "a failed rebuild must not leave background sync stopped"
    );
    assert!(mgr.shutdown().await.all_clean());
}

/// An earlier stop's timed-out drain latched the gate and the host then
/// started the loop again. A rebuild that also times out cannot clear the
/// latch, so it must not restart a loop whose every pass would bail. The
/// retry that drains clears the latch, and only then does `start` run passes.
#[cfg(feature = "shielded")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_not_restart_background_shielded_sync_into_a_latched_gate() {
    let mgr = make_manager();
    let sync = &mgr.shielded_sync_manager;
    let wedged = sync.hold_sync_slot();
    assert!(!sync.quiesce_within(Duration::from_millis(50)).await);
    Arc::clone(sync).start();
    assert!(sync.is_running(), "the latch does not stop a host start");

    let result = mgr
        .rebuild_shielded_tree_within(Duration::from_millis(50))
        .await;

    assert!(
        matches!(result, Err(PlatformWalletError::ShutdownIncomplete(_))),
        "the wedged pass must time the quiesce out: {result:?}"
    );
    assert!(
        !sync.is_running(),
        "the latched gate bars every pass, so the loop must not report running"
    );

    drop(wedged);
    let retry = mgr
        .rebuild_shielded_tree_within(Duration::from_millis(50))
        .await;
    assert!(
        matches!(retry, Err(PlatformWalletError::ShieldedStoreError(_))),
        "the retry drains and then finds no coordinator: {retry:?}"
    );
    assert!(!sync.is_running(), "only the host restarts a skipped loop");
    Arc::clone(sync).start();
    assert_a_shielded_pass_completes(sync).await;
    assert!(mgr.shutdown().await.all_clean());
}

#[cfg(feature = "shielded")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_restart_background_shielded_sync_after_the_latched_pass_drains() {
    let mgr = make_manager();
    let sync = &mgr.shielded_sync_manager;
    let wedged = sync.hold_sync_slot();
    assert!(!sync.quiesce_within(Duration::ZERO).await);
    let paused = PausePoint {
        was_running: true,
        ..sync.pause_point()
    };
    drop(wedged);

    Arc::clone(sync)
        .resume_after_pause(paused)
        .expect("restart");

    assert!(sync.is_running());
    assert_a_shielded_pass_completes(sync).await;
    assert!(mgr.shutdown().await.all_clean());
}

/// The reset took effect but the restart panicked on the blocking pool:
/// the host gets the typed error, not a phantom success, and the loop
/// reports stopped. `start_thread` panics on a current-thread runtime,
/// which makes the panic real rather than injected.
#[cfg(feature = "shielded")]
#[test]
fn should_report_a_typed_error_when_the_restart_panics_after_a_reset() {
    let multi_thread = tokio::runtime::Runtime::new().expect("multi-thread runtime");
    let (mgr, _dir) = multi_thread.block_on(async {
        let mgr = make_manager();
        let dir = tempfile::tempdir().expect("temp dir");
        mgr.configure_shielded(dir.path().join("tree.sqlite"))
            .await
            .expect("configure shielded");
        Arc::clone(&mgr.shielded_sync_manager).start();
        (mgr, dir)
    });
    let current_thread = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");

    let result = current_thread.block_on(mgr.rebuild_shielded_tree());

    assert!(
        matches!(
            result,
            Err(PlatformWalletError::ShieldedSyncRestartFailed(_))
        ),
        "the restart panicked: {result:?}"
    );
    assert!(!mgr.shielded_sync_manager.is_running());
    assert!(multi_thread.block_on(mgr.shutdown()).all_clean());
}

/// A sealed gate never reopens, so a rebuild outcome racing shutdown must
/// not restart the loop.
#[cfg(feature = "shielded")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_not_restart_background_shielded_sync_into_a_sealed_gate() {
    let mgr = make_manager();
    let sync = &mgr.shielded_sync_manager;
    assert!(sync.quiesce_sealed_within(Duration::from_secs(1)).await);
    // Sampled after the sealing stop, so only the seal can refuse the restart.
    let paused = PausePoint {
        was_running: true,
        ..sync.pause_point()
    };

    Arc::clone(sync)
        .resume_after_pause(paused)
        .expect("no restart is no failure");

    assert!(!sync.is_running());
    assert!(mgr.shutdown().await.all_clean());
}

/// Without serialization, a second rebuild reads the loop as stopped
/// because the first has quiesced it, and then its clearing latch refuses
/// the first's restart: both return `Ok` with background sync stopped.
#[cfg(feature = "shielded")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_keep_background_shielded_sync_running_across_concurrent_rebuilds() {
    let mgr = make_manager();
    let dir = tempfile::tempdir().expect("temp dir");
    mgr.configure_shielded(dir.path().join("tree.sqlite"))
        .await
        .expect("configure shielded");
    let coordinator = mgr.shielded_coordinator().await.expect("coordinator");
    Arc::clone(&mgr.shielded_sync_manager).start();

    // Park the first rebuild on the store lock, after it has quiesced the loop.
    let store_guard = coordinator.store().write().await;
    let first = tokio::spawn({
        let mgr = Arc::clone(&mgr);
        async move { mgr.rebuild_shielded_tree().await }
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while mgr.shielded_sync_manager.is_running() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the first rebuild never quiesced the background loop");
    let second = tokio::spawn({
        let mgr = Arc::clone(&mgr);
        async move { mgr.rebuild_shielded_tree().await }
    });
    // Lets the second rebuild enter; a serialized one parks at its entry.
    tokio::time::sleep(Duration::from_millis(100)).await;

    drop(store_guard);
    first.await.expect("first task").expect("first rebuild");
    second.await.expect("second task").expect("second rebuild");

    assert!(
        mgr.shielded_sync_manager.is_running(),
        "both rebuilds returned Ok, so the loop that was running must still run"
    );
    assert!(mgr.shutdown().await.all_clean());
}

/// Parks the first shielded pass in its completion callback, on the loop
/// thread, so that thread cannot exit until [`Self::release`] is called.
#[cfg(feature = "shielded")]
#[derive(Default)]
struct WedgedCompletion {
    entered: std::sync::atomic::AtomicBool,
    released: std::sync::atomic::AtomicBool,
}

#[cfg(feature = "shielded")]
impl WedgedCompletion {
    fn release(&self) {
        self.released
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

#[cfg(feature = "shielded")]
impl EventHandler for WedgedCompletion {}

#[cfg(feature = "shielded")]
impl PlatformEventHandler for WedgedCompletion {
    fn on_shielded_sync_completed(
        &self,
        _summary: &crate::manager::shielded_sync::ShieldedSyncPassSummary,
    ) {
        self.entered
            .store(true, std::sync::atomic::Ordering::SeqCst);
        while !self.released.load(std::sync::atomic::Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// The restart reaps the prior loop thread, spinning for up to the registry
/// backstop while that thread is still finishing. That must not occupy an
/// async worker. With one worker, a task can observe the restarted loop
/// before the rebuild completes only if the reap left the worker free: a
/// reap on the worker runs through to the rebuild's completion in one poll.
#[cfg(feature = "shielded")]
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn should_not_block_an_async_worker_while_the_restart_reaps_the_prior_loop() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let wedge = Arc::new(WedgedCompletion::default());
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let mgr = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::new(NoopTestPersister),
        Arc::clone(&wedge) as Arc<dyn PlatformEventHandler>,
    ));
    Arc::clone(&mgr.shielded_sync_manager).start();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !wedge.entered.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("the loop's first pass never reached its completion callback");

    let rebuild_done = Arc::new(AtomicBool::new(false));
    let observer = tokio::spawn({
        let mgr = Arc::clone(&mgr);
        let wedge = Arc::clone(&wedge);
        let rebuild_done = Arc::clone(&rebuild_done);
        async move {
            let mut saw_stopped = false;
            loop {
                let done = rebuild_done.load(Ordering::SeqCst);
                let running = mgr.shielded_sync_manager.is_running();
                saw_stopped |= !running;
                if done || (saw_stopped && running) {
                    wedge.release();
                    return done;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
    });
    let rebuild = tokio::spawn({
        let mgr = Arc::clone(&mgr);
        let rebuild_done = Arc::clone(&rebuild_done);
        async move {
            let result = mgr
                .rebuild_shielded_tree_within(Duration::from_millis(50))
                .await;
            rebuild_done.store(true, Ordering::SeqCst);
            result
        }
    });

    let done_before_observed = observer.await.expect("observer task");
    let result = rebuild.await.expect("rebuild task");

    assert!(
        !done_before_observed,
        "the restart's reap occupied the only async worker for its whole backstop"
    );
    assert!(
        matches!(result, Err(PlatformWalletError::ShutdownIncomplete(_))),
        "the wedged pass must time the quiesce out: {result:?}"
    );
    assert!(mgr.shielded_sync_manager.is_running());
    assert!(mgr.shutdown().await.all_clean());
}

#[tokio::test]
async fn should_report_an_incomplete_reset_for_a_wallet_whose_registration_is_not_published() {
    const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
         abandon abandon abandon abandon abandon about";

    let manager = make_manager();
    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    let register = || {
        manager.create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
    };
    let publish = |wallet: &Arc<PlatformWallet>| {
        manager.wallets.rcu(|wallets| {
            let mut next = BTreeMap::clone(wallets);
            next.insert(wallet.wallet_id(), Arc::clone(wallet));
            next
        });
    };

    let old = register().await.unwrap();
    let wallet_id = old.wallet_id();
    manager.remove_wallet(&wallet_id).await.unwrap();
    let current = register().await.unwrap();
    assert_eq!(current.wallet_id(), wallet_id);
    current.platform().restore_sync_state(120, 999, 119).await;

    publish(&old);
    let incomplete = manager.reset_platform_address_sync_state().await;
    assert_matches!(
        incomplete,
        Err(crate::error::PlatformWalletError::ShutdownIncomplete(_))
    );
    assert!(incomplete.expect_err("incomplete").is_retryable());
    assert_eq!(current.platform().sync_watermark().await, Some(119));

    publish(&current);
    manager.reset_platform_address_sync_state().await.unwrap();
    assert_eq!(current.platform().sync_watermark().await, None);

    manager.remove_wallet(&wallet_id).await.unwrap();
    publish(&current);
    manager.reset_platform_address_sync_state().await.unwrap();
}
