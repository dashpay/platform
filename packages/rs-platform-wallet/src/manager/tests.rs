use super::*;

use std::sync::OnceLock;

use dash_async::WorkerStatus;

use crate::changeset::flush_ledger::FlushLedgers;
use crate::changeset::{
    ClientStartState, FlushLedger, PersistenceError, PersistenceErrorKind, PlatformWalletChangeSet,
    PlatformWalletPersistence,
};
use crate::events::{EventHandler, PlatformEventHandler};
#[cfg(feature = "shielded")]
use crate::wallet::shielded::store::ShieldedStore;

struct NoopPersister;
impl PlatformWalletPersistence for NoopPersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        Ok(())
    }
    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

/// Records the highest `synced_height` any `store()` carried, into state
/// held OUTSIDE the persister — so a test can read the outcome after the
/// persister itself has been released.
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

/// The flush the manager makes itself, of the backfill record it replaces
/// before a wallet is published, is counted where the handles of that
/// wallet id count theirs. One that fails for good dropped what a handle
/// of an earlier wallet under the id still had buffered, and that handle
/// then vouches for nothing it stored: a flush of its own would succeed
/// over an empty buffer.
#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_count_its_backfill_flush_in_the_wallet_ids_flush_ledger() {
    use crate::wallet::persister::{NotDurable, WalletPersister};

    let persister = Arc::new(FatalFlushPersister);
    let mgr = PlatformWalletManager::new(
        Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk")),
        Arc::clone(&persister),
        Arc::new(NoopEventHandler) as Arc<dyn PlatformEventHandler>,
    );
    let wallet_id: WalletId = [7; 32];
    // As `PlatformWallet::new` makes the handle of a wallet under the id.
    let earlier = WalletPersister::new(
        wallet_id,
        Arc::clone(&persister) as Arc<dyn PlatformWalletPersistence>,
    );
    assert!(!earlier.buffered_writes_lost());

    // Coverage the wallet about to be published does not hold was
    // dropped, so the host's record is replaced and flushed.
    let mut cursors = mgr.durable_cursors.lock().await;
    let settled = mgr.settle_published_backfill(
        &mut cursors,
        wallet_id,
        DashPayBackfillRecord::default(),
        true,
        5,
        5,
    );
    assert!(settled.is_err(), "the flush failed for good");

    assert!(
        earlier.buffered_writes_lost(),
        "the earlier wallet's handle learns of the flush that dropped the buffer"
    );
    assert!(matches!(earlier.flush_durably(), Err(NotDurable::Lost)));
    // A handle made after it starts from what is on disk.
    let later = WalletPersister::new(
        wallet_id,
        Arc::clone(&persister) as Arc<dyn PlatformWalletPersistence>,
    );
    assert!(!later.buffered_writes_lost());
}

/// A buffering backend whose every store is taken at once by a flush of
/// another handle of the wallet id, as one from another thread would
/// take it before the storer's own flush. That flush fails, for good or
/// keeping what it took, and the storer's own then succeeds over a buffer
/// that does not hold the record.
struct OvertakenPersister {
    /// The ledger the other handle's flush is counted in, once known.
    ledger: OnceLock<Arc<FlushLedger>>,
    /// Whether the other flush fails for good.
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
            assert!(overtaking.is_err(), "the other handle's flush fails");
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

/// The manager's own flush of the backfill record it replaces succeeding
/// is not proof the record is on the host: a flush by a handle of an
/// earlier wallet under the id may have taken it first and failed. The
/// wallet is then not published, and the error says whether the record
/// is gone (the other flush failed for good) or still buffered for a
/// later flush (it kept what it took).
#[tokio::test]
async fn should_not_publish_over_a_backfill_record_another_flush_took() {
    for for_good in [true, false] {
        let persister = Arc::new(OvertakenPersister {
            ledger: OnceLock::new(),
            for_good,
        });
        let mgr = PlatformWalletManager::new(
            Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk")),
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
            .expect("set once");

        // Coverage the wallet about to be published does not hold was
        // dropped, so the host's record is replaced and flushed.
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
            Err(PlatformWalletError::PersisterFlush(error)) => assert_eq!(
                error.is_transient(),
                !for_good,
                "to be tried again only when the record is still buffered"
            ),
            other => panic!("the wallet is not published, got {other:?}"),
        }
    }
}

fn make_manager() -> Arc<PlatformWalletManager<NoopPersister>> {
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::new(NoopPersister),
        Arc::new(NoopEventHandler) as Arc<dyn PlatformEventHandler>,
    ))
}

/// The constructor must register [`SpendObservationHandler`] on the event
/// fan-out, over the LIVE wallets map: a spend-bearing wallet event
/// dispatched through the manager's
/// own `event_manager` must release a registered wallet's in-broadcast
/// fence. Dropping the handler from the constructor's handler list — the
/// accidental-omission regression this pins — fails the final assertion,
/// because nothing else on the fan-out calls `observe_spent`.
#[tokio::test]
async fn constructor_wires_spend_observation_into_the_event_fanout() {
    let mgr = make_manager();

    // A funded wallet registered in the manager's live wallets map — the
    // same map the constructor handed to its handlers.
    let (wallet_manager, wallet_id, generation, _signer) =
        crate::test_support::funded_wallet_manager(
            key_wallet::account::account_type::StandardAccountType::BIP44Account,
        )
        .await;
    let spv = Arc::new(SpvRuntime::new(
        Arc::clone(&wallet_manager),
        Arc::new(PlatformEventManager::new(Vec::new())),
    ));
    let wallet = Arc::new(PlatformWallet::new(
        Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk")),
        wallet_id,
        wallet_manager,
        Arc::clone(&generation),
        Arc::new(Notify::new()),
        Arc::new(NoopPersister) as Arc<dyn PlatformWalletPersistence>,
        Arc::new(crate::broadcaster::SpvBroadcaster::new(spv)),
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        crate::changeset::DurableCursors::default(),
    ));
    mgr.wallets.rcu(|wallets| {
        let mut next = std::collections::BTreeMap::clone(wallets);
        next.insert(wallet_id, Arc::clone(&wallet));
        next
    });

    // Fence an outpoint the way a dispatch does: pin, then settle into the
    // pending-spend phase that only an observed spend may end.
    let tx = dashcore::Transaction {
        version: 2,
        lock_time: 0,
        input: vec![dashcore::TxIn {
            previous_output: dashcore::OutPoint {
                txid: dashcore::Txid::from_slice(&[9u8; 32]).expect("txid"),
                vout: 0,
            },
            script_sig: dashcore::ScriptBuf::new(),
            sequence: 0xffff_ffff,
            witness: dashcore::Witness::new(),
        }],
        output: Vec::new(),
        special_transaction_payload: None,
    };
    generation.pin_in_broadcast(&tx).settle_pending_spend();
    assert!(
        generation.in_broadcast_conflict(&tx).is_some(),
        "the settled pin must leave the pending-spend fence up"
    );

    // The spend event, dispatched through the manager's OWN fan-out — not
    // a hand-built handler — so the assertion covers registration itself.
    mgr.event_manager
        .on_wallet_event(&crate::test_support::observed_spend_event(wallet_id, &tx));

    assert!(
        generation.in_broadcast_conflict(&tx).is_none(),
        "a spend event through the manager's event fan-out must release \
             the registered wallet's fence — is SpendObservationHandler still \
             in the constructor's handler list?"
    );
}

/// `shutdown()` joins every started coordinator through the shared
/// [`ThreadRegistry`], reports each as cleanly joined, and is
/// idempotent — a second call finds nothing running and still reports
/// clean. This is the barrier the previous discard-the-handle `start`
/// could not give: proof the loop OS threads have terminated before the
/// host drops the runtime.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_joins_started_coordinators_and_is_idempotent() {
    let mgr = make_manager();
    // Empty wallet/identity state, so each coordinator's first pass is a
    // no-op and no network I/O happens; the point is thread lifecycle.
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
        assert_eq!(
            report.per_worker.get(&worker),
            Some(&WorkerStatus::Ok),
            "{worker:?} must join cleanly"
        );
    }
    // The verdict must also cover the non-registry workers: SPV, the
    // DashPay payment-hook tracker, and the wallet-event adapter. A
    // report that omitted them could pass `all_clean()` while
    // callback-capable background work stayed live.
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

    // Second shutdown: the coordinators already joined, so the registry
    // reports them NotRunning and the report stays clean.
    let again = mgr.shutdown().await;
    assert!(again.all_clean(), "idempotent shutdown: {again:?}");
}

/// A joined `shutdown()` is the lossless drain: it keeps the manager — and
/// with it the persister — alive while the adapter finishes, so no
/// watermark buffered on the lossless channel is lost. A dirty `Drop`
/// promises nothing of the sort; see this type's `Drop` rustdoc.
///
/// Drives the real manager and keeps NO strong `Arc<P>`: the outcome is
/// read from state that outlives the persister, so no reference the test
/// itself holds open can keep the drain's target alive for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_joined_shutdown_commits_the_watermarks_a_live_manager_buffered() {
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet_manager::WalletInterface;

    // Canonical all-`abandon` BIP-39 test vector.
    const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
             abandon abandon abandon abandon abandon about";
    const TIP: u32 = 64;

    let highest_synced_height = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let persister = Arc::new(WatermarkPersister {
        highest_synced_height: Arc::clone(&highest_synced_height),
    });
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let manager = PlatformWalletManager::new(
        sdk,
        persister,
        Arc::new(NoopEventHandler) as Arc<dyn PlatformEventHandler>,
    );

    // `Some(0)` skips the SPV-tip birth-height lookup, so nothing here
    // touches the network.
    let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
        .expect("valid test mnemonic")
        .to_seed("");
    let wallet_id = manager
        .create_wallet_from_seed_bytes(
            key_wallet::Network::Testnet,
            &seed,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("register the test wallet")
        .wallet_id();

    // The upstream manager is the only producer on the lossless channel;
    // a forward watermark advance is its cheapest event.
    {
        let mut wallet_manager = manager.wallet_manager.write().await;
        for height in 1..=TIP {
            wallet_manager.update_wallet_synced_height(&wallet_id, height);
        }
    }

    let report = manager.shutdown().await;
    assert_eq!(
        report.per_worker.get(&WalletWorker::EventAdapter),
        Some(&WorkerStatus::Ok),
        "the adapter must have been joined, not timed out: {report:?}"
    );
    assert_eq!(
        highest_synced_height.load(std::sync::atomic::Ordering::SeqCst),
        TIP,
        "a joined shutdown must commit every watermark the manager emitted"
    );
}

/// `reset_platform_address_sync_state` must fail closed when the
/// in-flight pass does not drain: resetting watermarks and balances
/// under a live pass would let that pass's tail re-persist the state
/// the reset just cleared.
///
/// It must also leave no lifecycle latch stuck on the failure path —
/// the registry's clearing latch is released by its guard's `Drop`, so
/// a later retry (or a normal `start`) is not permanently barred.
#[tokio::test(start_paused = true)]
async fn reset_platform_address_state_fails_closed_on_a_wedged_pass() {
    let mgr = make_manager();

    // Wedge a pass: take the slot and never release it, as a pass stuck
    // in a network / persister await would.
    assert!(mgr.platform_address_sync().wedge_sync_slot_for_test());

    let error = tokio::time::timeout(
        Duration::from_secs(30),
        mgr.reset_platform_address_sync_state(),
    )
    .await
    .expect("the reset must be bounded by the drain budget, not hang")
    .expect_err("a wedged pass must abort the reset");
    assert!(
        matches!(
            error,
            crate::error::PlatformWalletError::ShutdownIncomplete(_)
        ),
        "expected ShutdownIncomplete so the FFI surfaces the typed code, got {error:?}"
    );

    assert!(
        !mgr.registry.is_clearing(WalletWorker::PlatformAddressSync),
        "the clearing latch must be released on the failure path"
    );
}

/// A concurrent holder's drop must NOT reopen admission while another
/// drain is still in flight.
///
/// RED against the close-then-hold-at-the-end gate: drain B closed the
/// gate but only became a *holder* after its final `is_syncing`
/// observation, so holder A dropping in that window stored
/// `closed = false` — a direct `sync_now` could then claim the slot,
/// pass the gate check, and run a full pass that B's caller (a
/// clear/reset about to wipe state) believed was impossible. With the
/// hold taken at drain entry, the gate is closed continuously from
/// B's first instruction to its guard's drop.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_drain_keeps_gate_closed_across_another_holders_drop() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let gate = Arc::new(QuiesceGate::default());
    let is_syncing = Arc::new(AtomicBool::new(false));

    // Holder A: a completed drain (idle coordinator) holding its guard.
    let guard_a = drain_pass(&gate, &is_syncing, || {}, Duration::from_secs(1))
        .await
        .expect("idle drain must succeed");

    // Drain B: in flight against a wedged pass, parked in its poll
    // loop. The guard cannot cross the task boundary (it borrows the
    // task-local gate Arc), so B holds it in-task and is driven over
    // channels.
    is_syncing.store(true, Ordering::Release);
    let gate_b = Arc::clone(&gate);
    let is_syncing_b = Arc::clone(&is_syncing);
    let (b_drained_tx, b_drained_rx) = tokio::sync::oneshot::channel::<bool>();
    let (b_release_tx, b_release_rx) = tokio::sync::oneshot::channel::<()>();
    let b = tokio::spawn(async move {
        let guard = drain_pass(&gate_b, &is_syncing_b, || {}, Duration::from_secs(5)).await;
        let _ = b_drained_tx.send(guard.is_some());
        // Keep the guard held (B's caller "is mutating") until driven.
        let _ = b_release_rx.await;
        drop(guard);
    });
    // Let B take its entry hold and enter the poll loop.
    tokio::time::sleep(Duration::from_millis(50)).await;

    // A finishes its mutation and drops. The gate must STAY closed:
    // B's drain is still deciding whether the pass has drained.
    drop(guard_a);
    assert!(
        gate.is_closed(),
        "a holder's drop must not reopen admission while a drain is in flight"
    );

    // Release the wedge; B's drain completes and its guard keeps the
    // gate closed until B's caller is done mutating.
    is_syncing.store(false, Ordering::Release);
    let b_drained = tokio::time::timeout(Duration::from_secs(2), b_drained_rx)
        .await
        .expect("drain B must complete once the pass drains")
        .expect("channel");
    assert!(b_drained, "drain B must succeed");
    assert!(gate.is_closed());

    b_release_tx.send(()).expect("drive B's guard drop");
    tokio::time::timeout(Duration::from_secs(2), b)
        .await
        .expect("B must finish")
        .expect("join");
    assert!(!gate.is_closed(), "last hold gone — admission restored");
}

/// The timeout latch composes with the entry-hold: a timed-out drain
/// leaves the gate closed even though its own hold is gone, and only
/// a later successful drain clears the latch.
#[tokio::test(start_paused = true)]
async fn timed_out_drain_latches_gate_closed_until_a_successful_drain() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let gate = QuiesceGate::default();
    let is_syncing = AtomicBool::new(true);

    assert!(
        drain_pass(&gate, &is_syncing, || {}, Duration::from_millis(50))
            .await
            .is_none(),
        "a wedged pass must time the drain out"
    );
    assert!(gate.is_closed(), "timed-out drain leaves the gate latched");

    // The wedge clears; the next drain succeeds, clears the latch, and
    // its guard's drop restores admission.
    is_syncing.store(false, Ordering::Release);
    let guard = drain_pass(&gate, &is_syncing, || {}, Duration::from_millis(50))
        .await
        .expect("drain must succeed once the pass drained");
    assert!(gate.is_closed());
    drop(guard);
    assert!(!gate.is_closed(), "successful drain clears the latch");
}

/// `reopen_if_drained` is what a loop (re)start uses to clear a
/// timeout latch: it must keep the gate closed while the wedged pass
/// still holds `is_syncing`, clear the latch once that pass is gone,
/// and never override a live hold or the seal.
#[tokio::test(start_paused = true)]
async fn reopen_if_drained_keeps_latch_while_pass_in_flight_and_clears_it_after() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let gate = QuiesceGate::default();
    let is_syncing = AtomicBool::new(true);

    assert!(
        drain_pass(&gate, &is_syncing, || {}, Duration::from_millis(50))
            .await
            .is_none(),
        "a wedged pass must time the drain out"
    );
    assert!(gate.is_closed(), "timed-out drain leaves the gate latched");

    // The wedged pass is still running: the latch must hold.
    assert!(
        !gate.reopen_if_drained(&is_syncing),
        "latch must survive while the wedged pass holds is_syncing"
    );
    assert!(gate.is_closed());

    // The wedged pass finished: a restart may clear the latch itself.
    is_syncing.store(false, Ordering::Release);
    assert!(gate.reopen_if_drained(&is_syncing));
    assert!(!gate.is_closed(), "cleared latch reopens admission");

    // Idempotent on an open gate.
    assert!(gate.reopen_if_drained(&is_syncing));
    assert!(!gate.is_closed());

    // A live hold still closes the gate even though the latch is clear.
    is_syncing.store(true, Ordering::Release);
    assert!(
        drain_pass(&gate, &is_syncing, || {}, Duration::from_millis(50))
            .await
            .is_none(),
        "a wedged pass must time the drain out"
    );
    is_syncing.store(false, Ordering::Release);
    let hold = gate.hold();
    assert!(gate.reopen_if_drained(&is_syncing), "latch is cleared");
    assert!(gate.is_closed(), "but the live hold keeps the gate closed");
    drop(hold);
    assert!(!gate.is_closed());

    // The seal wins over everything.
    gate.seal();
    assert!(gate.reopen_if_drained(&is_syncing));
    assert!(gate.is_closed(), "a sealed gate never reopens");
}

/// `SyncSlotGuard` must clear the `is_syncing` slot on panic unwind,
/// not just on normal fall-through. Without this, a pass that panics
/// leaves the flag latched and every subsequent `quiesce()` drain
/// burns its full budget before reporting non-clean — turning one
/// panicked pass into a permanently wedged (slow, never-clean)
/// teardown.
#[test]
fn sync_slot_guard_clears_flag_on_panic_unwind() {
    let flag = std::sync::atomic::AtomicBool::new(true);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _slot = SyncSlotGuard(&flag);
        panic!("pass body panicked");
    }));
    assert!(result.is_err(), "the pass body must have panicked");
    assert!(
        !flag.load(std::sync::atomic::Ordering::Acquire),
        "guard must clear the slot during unwind"
    );
}

/// A balance snapshot delivered while a lifecycle write to the
/// `wallets` map is in flight must still land in the wallet's
/// lock-free balance atomics. The event bus neither retries nor
/// coalesces, so a snapshot dropped here is gone for good: the
/// wallet keeps displaying the superseded totals until some later
/// event happens to carry a fresh balance, and nothing guarantees
/// one arrives.
///
/// When the map was a `tokio::sync::RwLock` and the handler used
/// `try_read()`, this exact delivery-under-contention scenario
/// dropped the snapshot (the pre-fix form of this test held
/// `wallets.write()` across the delivery and failed). With the map
/// an `ArcSwap`, the closest reachable window is a lifecycle writer
/// parked mid-`rcu`; the handler's `load()` must observe a committed
/// map and apply the balance immediately, before that writer
/// completes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn balance_snapshot_survives_wallets_map_write_contention() {
    use std::collections::BTreeMap;

    use crate::test_support::test_platform_wallet_manager;
    use crate::wallet::core::BalanceUpdateHandler;
    use key_wallet::wallet::balance::WalletCoreBalance;

    let (manager, wallet_id) = test_platform_wallet_manager().await;
    let wallet = manager
        .get_wallet(&wallet_id)
        .await
        .expect("fixture wallet is registered");

    // The production unit under test, holding the same map the
    // manager registers at construction.
    let handler = BalanceUpdateHandler::new(&manager.wallets);

    // Park a lifecycle writer mid-publication: its `rcu` closure has
    // read the current map but not yet committed the replacement.
    // This pins open the window in which the old lock-based map
    // made `try_read()` fail and lose the event.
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
    entered_rx
        .recv()
        .expect("the writer must reach its rcu closure");

    // Deliver the balance-bearing event while the write is in flight.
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

    // Observable immediately — before the lifecycle writer commits.
    assert_eq!(
        wallet.balance().confirmed(),
        corrected.confirmed(),
        "the balance snapshot was dropped: a lifecycle write to the wallets map \
             was in flight during delivery, and the bus will not re-deliver it"
    );

    release_tx.send(()).expect("writer still parked");
    writer.join().expect("writer thread completes");
}

/// How long a test gives a Clear to be refused. A refusal takes no wait
/// at all; the bound only turns a Clear that waits into a failure.
#[cfg(feature = "shielded")]
const REFUSAL_WAIT: Duration = Duration::from_secs(10);

/// A Clear requested while a shielded operation is admitted is refused
/// before the manager does anything: the sync loop it would have stopped
/// keeps running and the commitment tree keeps its leaves. Once the
/// operation has returned the Clear goes through, stopping the loop and
/// emptying the tree as before.
#[cfg(feature = "shielded")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_refuse_a_shielded_clear_and_keep_the_sync_loop_while_an_operation_is_admitted() {
    let manager = make_manager();
    let dir = tempfile::tempdir().expect("a directory");
    manager
        .configure_shielded(dir.path().join("tree.sqlite"))
        .await
        .expect("configured");
    let coordinator = manager.shielded_coordinator().await.expect("coordinator");
    coordinator
        .store()
        .write()
        .await
        .append_commitment(&[7u8; 32], true)
        .expect("a leaf");
    // No wallet is registered, so the loop's passes have nothing to scan.
    manager.shielded_sync_arc().start();
    assert!(manager.shielded_sync().is_running());

    let operation = coordinator.operation_guard().await;
    // Bounded: a Clear that went back to waiting for the operation would
    // otherwise hang here instead of failing.
    let refused = tokio::time::timeout(REFUSAL_WAIT, manager.clear_shielded())
        .await
        .expect("a refused Clear returns without waiting for the operation");
    assert!(
        matches!(
            refused,
            Err(PlatformWalletError::ShieldedOperationInProgress)
        ),
        "{refused:?}"
    );
    assert!(
        manager.shielded_sync().is_running(),
        "a refused Clear does not stop the sync loop"
    );
    assert_eq!(
        coordinator.store().read().await.tree_size().expect("size"),
        1,
        "a refused Clear resets nothing"
    );

    drop(operation);
    manager
        .clear_shielded()
        .await
        .expect("clear succeeds once the operation has returned");
    assert!(
        !manager.shielded_sync().is_running(),
        "the Clear that went through stopped the sync loop"
    );
    assert_eq!(
        coordinator.store().read().await.tree_size().expect("size"),
        0
    );
}

/// The balance handler the constructor registers holds only a `Weak` on
/// the wallets map, so it must be the manager's own map that it upgrades:
/// a balance-bearing event dispatched through the manager's fan-out has to
/// reach a wallet registered through the public lifecycle. A handler built
/// over a map nobody else owns would upgrade to nothing and drop every
/// snapshot, which this catches.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_deliver_a_balance_event_through_the_manager_fanout_to_a_live_wallet() {
    use std::collections::BTreeMap;

    use crate::test_support::test_platform_wallet_manager;
    use key_wallet::wallet::balance::WalletCoreBalance;

    let (manager, wallet_id) = test_platform_wallet_manager().await;
    let wallet = manager
        .get_wallet(&wallet_id)
        .await
        .expect("fixture wallet is registered");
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

    assert_eq!(
        wallet.balance().confirmed(),
        snapshot.confirmed(),
        "a balance event through the manager's fan-out must reach the live wallet"
    );
}

/// A dirty drop CANCELS the wallet-event adapter; it must never `abort` it.
/// An aborted task dies at whatever await it is parked on, taking with it
/// the events it had already pulled off the lossless channel — the loss the
/// channel exists to rule out. The parked sentinel below stands in for an
/// adapter mid-batch: it can only finish if the drop left it running.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropping_the_manager_does_not_abort_the_adapter_task() {
    let manager = make_manager();

    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
    let sentinel = tokio::spawn(async move {
        let _ = release_rx.await;
        let _ = done_tx.send(());
    });
    // Park the sentinel where the real adapter's handle lives, so the drop
    // path acts on it. The displaced adapter has its own cancel token and
    // exits on its own.
    manager.event_adapter_join.lock().await.replace(sentinel);

    drop(manager);

    release_tx
        .send(())
        .expect("the adapter task was aborted on drop: its receiver is already gone");
    tokio::time::timeout(std::time::Duration::from_secs(5), done_rx)
        .await
        .expect("the parked adapter task never resumed after the manager was dropped")
        .expect("the adapter task was aborted on drop: it never finished");
}

/// A platform address reset ("Clear") must not report a wallet as reset that it could
/// not reach. While a wallet is being registered, the inner wallet manager holds it before
/// its handle is published in `wallets`. A reset that took its list of handles earlier
/// then finds the handle it had refused (its wallet is no longer the registered one) and
/// no other handle for the id, and has reset nothing, in memory or in the store, for a
/// wallet that has read the stored rows. It says so with the error a host retries on, and
/// the same call succeeds once the handle is published.
#[tokio::test]
async fn should_report_an_incomplete_reset_for_a_wallet_whose_registration_is_not_published() {
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;

    // Canonical all-`abandon` BIP-39 test vector.
    const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
             abandon abandon abandon abandon abandon about";

    let manager = make_manager();
    let seed = Mnemonic::from_phrase(TEST_MNEMONIC)
        .expect("valid test mnemonic")
        .to_seed("");
    let register = || {
        manager.create_wallet_from_seed_bytes(
            key_wallet::Network::Testnet,
            &seed,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
    };
    let publish = |wallet: &Arc<PlatformWallet>| {
        manager.wallets.rcu(|wallets| {
            let mut next = std::collections::BTreeMap::clone(wallets);
            next.insert(wallet.wallet_id(), Arc::clone(wallet));
            next
        });
    };

    let old = register().await.expect("the wallet registers");
    let wallet_id = old.wallet_id();
    manager
        .remove_wallet(&wallet_id)
        .await
        .expect("the wallet is removed");
    let current = register().await.expect("the wallet registers again");
    assert_eq!(current.wallet_id(), wallet_id);
    current.platform().restore_sync_state(120, 999, 119).await;

    // As a reset finds things that took its list before the removal and runs while the
    // registration has inserted the wallet and not yet published its handle: the handle
    // it has is the old one.
    publish(&old);
    let incomplete = manager.reset_platform_address_sync_state().await;
    assert!(
        matches!(
            incomplete,
            Err(crate::error::PlatformWalletError::ShutdownIncomplete(_))
        ),
        "{incomplete:?}"
    );
    assert!(incomplete.expect_err("incomplete").is_retryable());
    assert_eq!(
        current.platform().sync_watermark().await,
        Some(119),
        "the wallet registered now was not reset"
    );

    // The registration publishes its handle, and the retry resets the wallet.
    publish(&current);
    manager
        .reset_platform_address_sync_state()
        .await
        .expect("the reset");
    assert_eq!(current.platform().sync_watermark().await, None);

    // A wallet that is simply gone is nothing to reset, and no error.
    manager
        .remove_wallet(&wallet_id)
        .await
        .expect("the wallet is removed");
    publish(&current);
    manager
        .reset_platform_address_sync_state()
        .await
        .expect("nothing is registered under the id");
}
