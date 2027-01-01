use super::*;
use crate::test_support::{
    prelude::*, test_platform_wallet_manager, test_platform_wallet_manager_with, GatedPersister,
    RecordingPersister,
};
use key_wallet::wallet::balance::WalletCoreBalance;

use crate::test_support::NoopTestPersister;

use dash_async::WorkerStatus;

use crate::events::EventHandler;
#[cfg(feature = "shielded")]
use crate::{
    broadcast_outcome::test_sdks::cold_sdk_without_answers,
    changeset::ShieldedSubwalletStartState,
    wallet::shielded::{store::ShieldedStore, SubwalletId},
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
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

struct NoopEventHandler;
impl EventHandler for NoopEventHandler {}
impl PlatformEventHandler for NoopEventHandler {}

#[tokio::test]
async fn should_not_publish_over_a_backfill_record_the_store_refused() {
    for kind in [PersistenceErrorKind::Transient, PersistenceErrorKind::Fatal] {
        let persister = Arc::new(RecordingPersister::new());
        let mgr = PlatformWalletManager::new(
            fixtures::mock_sdk(),
            Arc::clone(&persister),
            Arc::new(NoopEventHandler) as Arc<dyn PlatformEventHandler>,
        );
        persister.fail_next_store(kind);

        let mut cursors = mgr.durable_cursors.lock().await;
        let settled = mgr.settle_published_backfill(
            &mut cursors,
            [7; 32],
            DashPayBackfillRecord::default(),
            true,
            5,
            5,
        );

        match settled {
            Err(PlatformWalletError::PersisterStore(error)) => {
                assert_eq!(error.kind(), Some(kind))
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
        Arc::new(crate::changeset::CommitQueue::new(Arc::new(
            NoopTestPersister,
        ))),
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

#[tokio::test]
async fn should_refuse_to_resync_a_wallet_it_does_not_manage() {
    let manager = make_manager();
    assert_matches!(
        manager.resync_wallet(&[0x77; 32]).await,
        Err(PlatformWalletError::WalletNotFound(_))
    );
}

async fn synced_height<P: PlatformWalletPersistence + 'static>(
    manager: &PlatformWalletManager<P>,
    wallet_id: &WalletId,
) -> u32 {
    let wallet = manager.registered_wallet(wallet_id).await;
    let ledger = wallet.core().ledger().read().await.unwrap();
    ledger.core_wallet.synced_height()
}

/// A manager with one wallet scanned past its birth height, and the height a resync goes back to.
async fn manager_with_a_scanned_wallet() -> (
    Arc<PlatformWalletManager<RecordingPersister>>,
    Arc<RecordingPersister>,
    WalletId,
    u32,
) {
    let persister = Arc::new(RecordingPersister::new());
    let (manager, wallet_id) = test_platform_wallet_manager_with(Arc::clone(&persister)).await;
    let before_birth = {
        let wallet = manager.registered_wallet(&wallet_id).await;
        let mut ledger = wallet.core().ledger().write().await.unwrap();
        let birth_height = ledger.core_wallet.birth_height();
        ledger.core_wallet.update_synced_height(birth_height + 500);
        birth_height.saturating_sub(1)
    };
    persister.clear_stored();
    (manager, persister, wallet_id, before_birth)
}

fn stored_core_rewinds(persister: &RecordingPersister) -> Vec<Option<u32>> {
    persister
        .stored_changesets()
        .into_iter()
        .filter_map(|changeset| changeset.core)
        .filter(|core| core.synced_height_is_rewind)
        .map(|core| core.synced_height)
        .collect()
}

#[tokio::test]
async fn should_rewind_and_store_the_core_and_address_positions_on_resync() {
    let (manager, persister, wallet_id, before_birth) = manager_with_a_scanned_wallet().await;

    manager.resync_wallet(&wallet_id).await.unwrap();

    assert_eq!(synced_height(&manager, &wallet_id).await, before_birth);
    assert_eq!(stored_core_rewinds(&persister), vec![Some(before_birth)]);
    let positions: Vec<_> = persister
        .stored_changesets()
        .into_iter()
        .filter_map(|changeset| changeset.platform_addresses)
        .map(|addresses| {
            (
                addresses.sync_height,
                addresses.sync_timestamp,
                addresses.last_known_recent_block,
                addresses.addresses.len(),
            )
        })
        .collect();
    assert_eq!(positions, vec![(Some(0), Some(0), Some(0), 0)]);

    manager.resync_wallet(&wallet_id).await.unwrap();
    assert_eq!(
        stored_core_rewinds(&persister),
        vec![Some(before_birth); 2],
        "a repeated resync stores the position again"
    );
}

#[tokio::test]
async fn should_restart_the_other_scans_when_one_cannot_be_stored_on_resync() {
    let (manager, persister, wallet_id, before_birth) = manager_with_a_scanned_wallet().await;
    persister.fail_next_store(PersistenceErrorKind::Transient);

    manager.resync_wallet(&wallet_id).await.unwrap_err();

    assert_eq!(synced_height(&manager, &wallet_id).await, before_birth);
    assert!(persister
        .stored_changesets()
        .iter()
        .any(|changeset| changeset.platform_addresses.is_some()));
}

/// The host holds the position of an account no coordinator has bound, as before the first bind.
#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_rewind_a_shielded_account_that_is_not_bound_on_resync() {
    let resynced: Arc<std::sync::OnceLock<WalletId>> = Arc::default();
    let other_wallet: WalletId = [0x5A; 32];
    let host_wallet = Arc::clone(&resynced);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.sqlite");
    let is_restart_due = {
        let path = path.clone();
        move || {
            rusqlite::Connection::open(&path)
                .unwrap()
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM shielded_store_meta WHERE key = 'restart_due')",
                    [],
                    |row| row.get::<_, bool>(0),
                )
                .unwrap()
        }
    };
    let is_due_at_load = is_restart_due.clone();
    let persister = Arc::new(RecordingPersister::new().loading(move || {
        let mut start = ClientStartState::default();
        if host_wallet.get().is_some() {
            assert!(is_due_at_load(), "due before a position is rewound");
        }
        for wallet_id in host_wallet.get().into_iter().chain([&other_wallet]) {
            start.shielded.per_subwallet.insert(
                SubwalletId::new(*wallet_id, 3),
                ShieldedSubwalletStartState {
                    has_sync_state: true,
                    last_synced_index: 4096,
                    ..Default::default()
                },
            );
        }
        start
    }));
    let (manager, wallet_id) = test_platform_wallet_manager_with(Arc::clone(&persister)).await;
    manager.configure_shielded(&path).await.unwrap();
    let coordinator = manager.shielded_coordinator().await.unwrap();
    coordinator
        .store()
        .write()
        .await
        .append_commitment(&[7u8; 32], true)
        .unwrap();
    resynced.set(wallet_id).unwrap();

    persister.fail_next_load(PersistenceErrorKind::Transient);
    assert!(manager.resync_wallet(&wallet_id).await.is_err());
    assert_eq!(coordinator.store().read().await.tree_size().unwrap(), 1);
    assert!(is_restart_due());

    manager.resync_wallet(&wallet_id).await.unwrap();

    assert_eq!(coordinator.store().read().await.tree_size().unwrap(), 0);
    assert!(!is_restart_due());
    let rewound: Vec<_> = persister
        .committed(&wallet_id)
        .into_iter()
        .filter_map(|changeset| changeset.shielded)
        .flat_map(|shielded| shielded.synced_indices)
        .collect();
    assert_eq!(rewound, vec![(SubwalletId::new(wallet_id, 3), 0)]);
}

#[cfg(feature = "shielded")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_empty_the_shielded_tree_and_keep_its_loop_running_on_resync() {
    let (manager, _persister, wallet_id, _) = manager_with_a_scanned_wallet().await;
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

    manager.resync_wallet(&wallet_id).await.unwrap();

    assert!(manager.shielded_sync().is_running());
    assert_eq!(coordinator.store().read().await.tree_size().unwrap(), 0);
    manager.shielded_sync().stop();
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

/// A wallet of `manager`, built the way a host's wallets are.
async fn wallet_of(manager: &PlatformWalletManager<NoopTestPersister>) -> Arc<PlatformWallet> {
    const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
         abandon abandon abandon abandon abandon about";
    let seed = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap().to_seed("");
    manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &seed,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_end_asset_lock_waits_without_deadline_of_its_wallets_on_shutdown() {
    let manager = make_manager();
    let wallet = wallet_of(&manager).await;
    assert!(!wallet.core().closing().is_cancelled());

    assert!(manager.shutdown().await.all_clean());

    assert!(wallet.core().closing().is_cancelled());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_end_asset_lock_waits_without_deadline_when_asked_and_stay_usable_otherwise() {
    let manager = make_manager();
    let wallet = wallet_of(&manager).await;

    assert!(!manager.asset_lock_waits_without_deadline_ended());

    manager.end_asset_lock_waits_without_deadline();
    manager.end_asset_lock_waits_without_deadline();

    assert!(manager.asset_lock_waits_without_deadline_ended());
    assert!(wallet.core().closing().is_cancelled());
    assert!(manager.shutdown().await.all_clean());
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

/// A fee estimate makes no request, so configuring the shielded pool has to learn the version it
/// is priced at.
#[cfg(feature = "shielded")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_learn_the_network_s_version_once_shielded_is_configured() {
    let latest = PlatformVersion::latest().protocol_version;
    let sdk = Arc::new(fixtures::sdk_behind_its_network(14, latest).await);
    let manager = PlatformWalletManager::new(
        Arc::clone(&sdk),
        Arc::new(NoopTestPersister),
        Arc::new(NoopEventHandler) as Arc<dyn PlatformEventHandler>,
    );
    assert_eq!(sdk.protocol_version_number(), 14);
    let dir = tempfile::tempdir().unwrap();

    manager
        .configure_shielded(dir.path().join("tree.sqlite"))
        .await
        .unwrap();

    tokio::time::timeout(Duration::from_secs(10), async {
        while sdk.protocol_version_number() != latest {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(manager.shutdown().await.all_clean());
}

#[cfg(feature = "shielded")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_end_a_version_read_no_node_answers_at_shutdown() {
    let (sdk, _node) = cold_sdk_without_answers();
    let manager = PlatformWalletManager::new(
        Arc::new(sdk),
        Arc::new(NoopTestPersister),
        Arc::new(NoopEventHandler) as Arc<dyn PlatformEventHandler>,
    );
    let dir = tempfile::tempdir().unwrap();
    manager
        .configure_shielded(dir.path().join("tree.sqlite"))
        .await
        .unwrap();

    let started = std::time::Instant::now();
    assert!(manager.shutdown().await.all_clean());
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_report_a_clean_shutdown_while_a_store_has_not_returned() {
    let persister = Arc::new(GatedPersister::new(RecordingPersister::new()));
    let gate = persister.gate();
    let manager = PlatformWalletManager::new(
        fixtures::mock_sdk(),
        Arc::clone(&persister),
        Arc::new(NoopEventHandler) as Arc<dyn PlatformEventHandler>,
    );
    gate.close();
    let stuck = {
        let commits = manager.commits.register([7; 32]);
        std::thread::spawn(move || commits.commit(PlatformWalletChangeSet::default()))
    };
    gate.wait_for_held(1);

    let report = manager.shutdown().await;
    assert_eq!(
        report.per_worker.get(&WalletWorker::StoreSettlement),
        Some(&WorkerStatus::Timeout)
    );
    assert!(!report.all_clean());

    gate.open();
    stuck.join().unwrap().unwrap();
    assert!(manager.shutdown().await.all_clean());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_not_report_a_clean_shutdown_while_the_store_refuses_a_change() {
    let (manager, persister, wallet_id, _) = manager_with_a_scanned_wallet().await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let outpoint = dashcore::OutPoint::new(dashcore::Txid::from_slice(&[0x5E; 32]).unwrap(), 0);
    persister.refuse_stores(Some(PersistenceErrorKind::Transient));
    wallet.lock_outpoint(outpoint).await.unwrap_err();

    let report = manager.shutdown().await;
    assert_matches!(
        report.per_worker.get(&WalletWorker::StoreSettlement),
        Some(WorkerStatus::Error(_))
    );
    assert!(!report.all_clean());

    persister.refuse_stores(None);
    assert!(manager.shutdown().await.all_clean());
    assert!(persister
        .committed(&wallet_id)
        .iter()
        .filter_map(|changeset| changeset.core.as_ref())
        .any(|core| core.outpoint_locks.get(&outpoint) == Some(&true)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_store_what_a_wallet_owes_before_it_is_removed() {
    let (manager, persister, wallet_id, _) = manager_with_a_scanned_wallet().await;
    let wallet = manager.registered_wallet(&wallet_id).await;
    let outpoint = dashcore::OutPoint::new(dashcore::Txid::from_slice(&[0x5E; 32]).unwrap(), 0);
    persister.fail_next_store(PersistenceErrorKind::Transient);
    wallet.lock_outpoint(outpoint).await.unwrap_err();

    manager.remove_wallet(&wallet_id).await.unwrap();

    assert!(persister
        .committed(&wallet_id)
        .iter()
        .filter_map(|changeset| changeset.core.as_ref())
        .any(|core| core.outpoint_locks.get(&outpoint) == Some(&true)));
}
