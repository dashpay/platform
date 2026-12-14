use super::*;

use std::future::pending;
use std::pin::pin;
use std::task::{Context, Waker};

use dashcore::ephemerealdata::chain_lock::ChainLock;
use dashcore::{OutPoint, Txid};
use key_wallet::account::{AccountType, StandardAccountType};
use key_wallet::bip32::ChildIndex;
use key_wallet::test_utils::TestWalletContext;
use key_wallet_manager::WalletInterface;
use tokio::time::timeout;

use crate::events::PlatformEventManager;
use crate::manager::accessors::classify_outpoints;
use crate::manager::accessors::txo_inventory_tests::{
    bip44_account_0, collateral_burn, funding, in_block, manager_with, query,
};

const TIP: u32 = 2_535_898;

fn progress(state: SyncState, filters: Option<(u32, u32)>, headers: u32) -> ScanProgress {
    ScanProgress {
        state,
        filters: filters.map(|(current, target)| PhaseHeights { current, target }),
        headers: Some(PhaseHeights {
            current: headers,
            target: headers,
        }),
    }
}

fn steady() -> ScanProgress {
    progress(SyncState::WaitForEvents, Some((TIP, TIP)), TIP)
}

fn syncing() -> ScanProgress {
    progress(SyncState::Syncing, Some((199_999, TIP)), TIP)
}

/// What a client that is not running reports.
fn not_running() -> ScanProgress {
    ScanProgress {
        state: SyncState::WaitForEvents,
        filters: None,
        headers: None,
    }
}

#[test]
fn the_steady_state_gate_refuses_an_unfinished_scan() {
    assert!(!syncing().is_steady());
    assert!(!progress(SyncState::WaitingForConnections, None, TIP).is_steady());
    assert!(!progress(SyncState::Error, Some((TIP, TIP)), TIP).is_steady());
    assert!(
        !progress(SyncState::WaitForEvents, Some((2_535_800, TIP)), TIP).is_steady(),
        "waiting for events with the filter phase behind its target is a scan still running"
    );
    assert!(
        !progress(SyncState::WaitForEvents, None, TIP).is_steady(),
        "no filter phase at all proves nothing"
    );
    assert!(
        !progress(SyncState::WaitForEvents, Some((0, 0)), TIP).is_steady(),
        "a filter phase with no target proves nothing"
    );
    assert!(!not_running().is_steady());
    assert!(progress(SyncState::Synced, Some((TIP, TIP)), TIP).is_steady());
    assert!(steady().is_steady(), "dash-spv's fully synced steady state");
}

#[test]
fn the_tip_is_the_filter_height_falling_back_to_the_header_tip() {
    assert_eq!(steady().scan_tip(), Some(TIP));
    assert_eq!(
        progress(SyncState::Synced, None, TIP).scan_tip(),
        Some(TIP),
        "falls back to the header tip"
    );
    assert_eq!(
        progress(SyncState::Synced, Some((0, 0)), 2_535_000).scan_tip(),
        Some(2_535_000),
        "a filter phase at height 0 falls back too"
    );
    assert_eq!(not_running().scan_tip(), None);
}

#[test]
fn a_default_progress_read_is_not_steady_and_has_no_tip() {
    let read = ScanProgress::from_sync_progress(&SyncProgress::default());
    assert_eq!(read, not_running());
}

#[test]
fn the_scan_gate_checks_steady_state_then_the_tip_then_the_fault() {
    assert_eq!(txo_reconcile_scan_gate(Some(steady()), false), Ok(TIP));
    assert_eq!(
        txo_reconcile_scan_gate(None, false),
        Err(TxoReconcileSkip::NotSteadyState),
        "a client that is not running is not steady"
    );
    assert_eq!(
        txo_reconcile_scan_gate(Some(syncing()), true),
        Err(TxoReconcileSkip::NotSteadyState)
    );
    let synced_without_heights = ScanProgress {
        state: SyncState::Synced,
        filters: None,
        headers: None,
    };
    assert_eq!(
        txo_reconcile_scan_gate(Some(synced_without_heights), true),
        Err(TxoReconcileSkip::TipUnavailable)
    );
    assert_eq!(
        txo_reconcile_scan_gate(Some(steady()), true),
        Err(TxoReconcileSkip::SyncFaultDetected),
        "a rejected round means rows are missing by design"
    );
}

#[test]
fn the_wallet_gate_uses_the_engines_watermark_within_the_tip_margin() {
    // `synced_height + margin >= tip`.
    assert_eq!(
        txo_reconcile_wallet_gate(Some(1_565_211), 1_565_211),
        Ok(())
    );
    assert_eq!(
        txo_reconcile_wallet_gate(Some(1_565_205), 1_565_211),
        Ok(())
    );
    assert_eq!(
        txo_reconcile_wallet_gate(Some(1_565_204), 1_565_211),
        Err(TxoReconcileSkip::WalletBehindTip)
    );
    assert_eq!(
        txo_reconcile_wallet_gate(Some(0), 1_565_211),
        Err(TxoReconcileSkip::WalletBehindTip),
        "a wallet added behind the tip is still being scanned"
    );
    assert_eq!(
        txo_reconcile_wallet_gate(None, 3),
        Err(TxoReconcileSkip::WalletUnknown)
    );
    assert_eq!(
        txo_reconcile_wallet_gate(Some(u32::MAX), u32::MAX),
        Ok(()),
        "the margin saturates rather than overflowing"
    );
}

fn row(height: u32, is_confirmed: bool) -> WalletUtxoRow {
    let mut script = vec![0x76, 0xa9, 0x14];
    script.extend([0x5b; 20]);
    script.extend([0x88, 0xac]);
    WalletUtxoRow {
        account_type: AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        },
        outpoint: OutPoint {
            txid: Txid::from_byte_array([0x11; 32]),
            vout: 0,
        },
        value_duffs: 19_549,
        script_pubkey: script,
        address: "yStxXHHzhAx58JhaPBNhn3xsH93UwBM2nd".to_owned(),
        height,
        is_confirmed,
        is_instantlocked: false,
        is_coinbase: false,
        is_locked: false,
    }
}

#[test]
fn a_coin_is_healed_only_at_one_hundred_engine_confirmations() {
    let tip = 1_000_000;
    assert_eq!(
        txo_heal_verdict(&row(tip - 99, true), tip),
        TxoHealVerdict::Eligible,
        "the tip block counts: 100 confirmations"
    );
    assert_eq!(
        txo_heal_verdict(&row(tip - 98, true), tip),
        TxoHealVerdict::Immature,
        "99 confirmations ages into a later run"
    );
    assert_eq!(
        txo_heal_verdict(&row(tip - 500, false), tip),
        TxoHealVerdict::Immature,
        "a coin the engine does not call confirmed is never healed, however deep"
    );
    assert_eq!(
        txo_heal_verdict(&row(0, true), tip),
        TxoHealVerdict::Immature,
        "no height"
    );
    assert_eq!(
        txo_heal_verdict(&row(tip + 1, true), tip),
        TxoHealVerdict::Immature,
        "above the tip"
    );
}

#[test]
fn a_coin_the_store_could_not_file_is_invalid() {
    let tip = 1_000_000;
    let mut no_script = row(500_000, true);
    no_script.script_pubkey.clear();
    assert_eq!(txo_heal_verdict(&no_script, tip), TxoHealVerdict::Invalid);
    let mut no_address = row(500_000, true);
    no_address.address.clear();
    assert_eq!(txo_heal_verdict(&no_address, tip), TxoHealVerdict::Invalid);
    let mut immature_and_invalid = row(tip, false);
    immature_and_invalid.address.clear();
    assert_eq!(
        txo_heal_verdict(&immature_and_invalid, tip),
        TxoHealVerdict::Invalid,
        "validity is judged first"
    );
}

#[test]
fn an_unknown_wallet_is_an_empty_terminal_heal_page() {
    let wm = WalletManager::<PlatformWalletInfo>::new(dashcore::Network::Testnet);
    let (rows, has_more) = txo_heal_page(&wm, &[0xEE; 32], None, 10, TIP);
    assert!(rows.is_empty());
    assert!(!has_more);
}

#[test]
fn an_empty_heal_page_is_always_the_last() {
    assert_eq!(heal_page_next(&[], true), None);
    assert_eq!(heal_page_next(&[], false), None);
    let rows = [(row(TIP, true), TxoHealVerdict::Eligible)];
    assert_eq!(heal_page_next(&rows, false), None);
    assert_eq!(
        heal_page_next(&rows, true),
        Some((rows[0].0.account_type, rows[0].0.outpoint))
    );
}

/// A run's empty heal page reports no more pages and moves the wallet
/// on to the classify pass.
#[tokio::test]
async fn an_empty_heal_page_ends_the_heal_pass() {
    let reconciler = reconciler();
    assert!(reconciler.claim_without_gate(&A, TIP).is_some());
    let ((rows, has_more), held) = page(reconciler.heal_page_held(&A, 10).await);
    drop(held);
    assert!(rows.is_empty());
    assert!(!has_more);
    assert!(reconciler.heal_page_applied(&A));
    assert_eq!(
        lock_schedule(&reconciler.schedule).checkpoints.get(&A),
        Some(&Checkpoint::Classify(Vec::new()))
    );
}

#[test]
fn a_stale_page_is_retried_five_times_in_a_row_then_the_run_stops() {
    for stale_in_a_row in 1..=5 {
        assert!(txo_reconcile_retry_stale_page(stale_in_a_row));
    }
    assert!(!txo_reconcile_retry_stale_page(6));
    assert_eq!(TXO_RECONCILE_MAX_STALE_RETRIES, 5);
}

const A: WalletId = [0xA1; 32];
const B: WalletId = [0xB2; 32];

/// What a host does with the wallets it is told are due: claims each at
/// `at` and finishes it there.
fn run(schedule: &mut TxoReconcileSchedule, due: &[WalletId], at: Instant) {
    for wallet_id in due {
        assert!(schedule.try_begin(*wallet_id, at));
        schedule.finish(wallet_id, TxoReconcileFinish::Ran, at);
    }
}

#[test]
fn every_wallet_runs_on_the_rising_edge_into_steady_state() {
    let mut schedule = TxoReconcileSchedule::default();
    let t0 = Instant::now();
    assert!(schedule.due_wallets(false, 1, [A, B], t0).is_empty());
    assert_eq!(schedule.due_wallets(true, 1, [A, B], t0), vec![A, B]);
    run(&mut schedule, &[A, B], t0);
    assert!(
        schedule
            .due_wallets(true, 1, [A, B], t0 + Duration::from_secs(1))
            .is_empty(),
        "the next poll inside the cadence schedules nothing"
    );
}

#[test]
fn a_steady_client_runs_each_wallet_again_on_its_own_cadence() {
    let mut schedule = TxoReconcileSchedule::default();
    let t0 = Instant::now();
    let half = TXO_RECONCILE_CADENCE / 2;
    assert_eq!(schedule.due_wallets(true, 1, [A], t0), vec![A]);
    run(&mut schedule, &[A], t0);
    // A wallet loaded while steady never ran: it is due at once, on its
    // own clock.
    assert_eq!(schedule.due_wallets(true, 1, [A, B], t0 + half), vec![B]);
    run(&mut schedule, &[B], t0 + half);
    assert_eq!(
        schedule.due_wallets(true, 1, [A, B], t0 + TXO_RECONCILE_CADENCE),
        vec![A]
    );
    run(&mut schedule, &[A], t0 + TXO_RECONCILE_CADENCE);
    assert_eq!(
        schedule.due_wallets(true, 1, [A, B], t0 + half + TXO_RECONCILE_CADENCE),
        vec![B]
    );
    run(&mut schedule, &[B], t0 + half + TXO_RECONCILE_CADENCE);
    // A finished run restarts that wallet's cadence from its finish.
    let a_ran = t0 + TXO_RECONCILE_CADENCE + half + half / 2;
    assert!(schedule.try_begin(A, a_ran - Duration::from_secs(60)));
    schedule.finish(&A, TxoReconcileFinish::Ran, a_ran);
    assert!(schedule
        .due_wallets(true, 1, [A, B], t0 + 2 * TXO_RECONCILE_CADENCE)
        .is_empty());
    assert_eq!(
        schedule.due_wallets(true, 1, [A, B], a_ran + TXO_RECONCILE_CADENCE),
        vec![A, B]
    );
}

#[test]
fn a_wallet_with_a_run_in_flight_is_never_scheduled_or_started_again() {
    let mut schedule = TxoReconcileSchedule::default();
    let t0 = Instant::now();
    assert!(schedule.try_begin(A, t0));
    assert!(
        !schedule.try_begin(A, t0),
        "a second run for the same wallet is refused"
    );
    assert_eq!(
        schedule.due_wallets(true, 1, [A, B], t0),
        vec![B],
        "not even on the rising edge"
    );
    schedule.finish(&A, TxoReconcileFinish::NotRun, Instant::now());
    assert!(schedule.try_begin(A, t0));
}

#[test]
fn a_wallet_the_host_skips_is_due_again_on_the_next_poll() {
    // The host learns of a wallet the engine already holds before it
    // can run it (its own wrapper is still being built), and skips it.
    // Being reported spent none of its cadence.
    let mut schedule = TxoReconcileSchedule::default();
    let t0 = Instant::now();
    let second = Duration::from_secs(1);
    assert_eq!(schedule.due_wallets(true, 1, [A, B], t0), vec![A, B]);
    run(&mut schedule, &[A], t0);
    assert_eq!(
        schedule.due_wallets(true, 1, [A, B], t0 + second),
        vec![B],
        "the skipped wallet is reported again"
    );
    assert_eq!(
        schedule.due_wallets(true, 1, [A, B], t0 + 2 * second),
        vec![B],
        "and again, until a run claims it"
    );
    run(&mut schedule, &[B], t0 + 2 * second);
    assert!(schedule
        .due_wallets(true, 1, [A, B], t0 + 3 * second)
        .is_empty());
}

#[test]
fn a_wallet_the_host_skips_on_a_new_steady_state_is_due_until_claimed() {
    // A wallet ran recently, then SPV restarts into steady state. The
    // host skips it on the new session's first poll: it must not wait
    // out the old run's cadence.
    let mut schedule = TxoReconcileSchedule::default();
    let t0 = Instant::now();
    let second = Duration::from_secs(1);
    assert_eq!(schedule.due_wallets(true, 1, [A], t0), vec![A]);
    run(&mut schedule, &[A], t0);
    assert_eq!(
        schedule.due_wallets(true, 2, [A], t0 + second),
        vec![A],
        "a new steady state makes it due"
    );
    assert_eq!(
        schedule.due_wallets(true, 2, [A], t0 + 2 * second),
        vec![A],
        "and the skip consumed nothing"
    );
    run(&mut schedule, &[A], t0 + 2 * second);
    assert!(schedule
        .due_wallets(true, 2, [A], t0 + 3 * second)
        .is_empty());
}

#[test]
fn a_run_in_flight_across_a_new_steady_state_stamps_its_own_finish() {
    let mut schedule = TxoReconcileSchedule::default();
    let t0 = Instant::now();
    let second = Duration::from_secs(1);
    assert_eq!(schedule.due_wallets(true, 1, [A, B], t0), vec![A, B]);
    assert!(schedule.try_begin(A, t0));
    assert!(schedule.try_begin(B, t0));
    assert!(
        schedule
            .due_wallets(true, 2, [A, B], t0 + second)
            .is_empty(),
        "runs in flight are not reported"
    );
    // A went ahead and restarts its cadence; B's gate refused it in the
    // old session, so it never ran in the new one.
    schedule.finish(&A, TxoReconcileFinish::Ran, t0 + 2 * second);
    schedule.finish(&B, TxoReconcileFinish::NotRun, Instant::now());
    assert_eq!(
        schedule.due_wallets(true, 2, [A, B], t0 + 3 * second),
        vec![B]
    );
}

#[test]
fn a_claim_the_gate_refuses_still_restarts_the_cadence() {
    // A refused run is not retried on every poll: the claim itself
    // restarts the cadence.
    let mut schedule = TxoReconcileSchedule::default();
    let t0 = Instant::now();
    assert_eq!(schedule.due_wallets(true, 1, [A], t0), vec![A]);
    assert!(schedule.try_begin(A, t0));
    schedule.finish(&A, TxoReconcileFinish::NotRun, Instant::now());
    assert!(schedule
        .due_wallets(true, 1, [A], t0 + Duration::from_secs(1))
        .is_empty());
    assert_eq!(
        schedule.due_wallets(true, 1, [A], t0 + TXO_RECONCILE_CADENCE),
        vec![A]
    );
}

#[test]
fn leaving_steady_state_arms_the_next_rising_edge() {
    let mut schedule = TxoReconcileSchedule::default();
    let t0 = Instant::now();
    assert_eq!(schedule.due_wallets(true, 1, [A], t0), vec![A]);
    run(&mut schedule, &[A], t0);
    assert!(schedule
        .due_wallets(false, 1, [A], t0 + Duration::from_secs(1))
        .is_empty());
    assert_eq!(
        schedule.due_wallets(true, 1, [A], t0 + Duration::from_secs(2)),
        vec![A],
        "back in steady state: due again, cadence or not"
    );
}

#[test]
fn a_restart_between_two_polls_is_a_new_steady_state() {
    // SPV stops and restarts straight into steady state between two
    // polls: no poll saw it stopped, but the run session moved.
    let mut schedule = TxoReconcileSchedule::default();
    let t0 = Instant::now();
    assert_eq!(schedule.due_wallets(true, 1, [A, B], t0), vec![A, B]);
    run(&mut schedule, &[A, B], t0);
    assert!(schedule
        .due_wallets(true, 1, [A, B], t0 + Duration::from_secs(1))
        .is_empty());
    assert_eq!(
        schedule.due_wallets(true, 2, [A, B], t0 + Duration::from_secs(2)),
        vec![A, B],
        "the first steady read after the restart is a new steady state"
    );
    run(&mut schedule, &[A, B], t0 + Duration::from_secs(2));
    assert!(
        schedule
            .due_wallets(true, 2, [A, B], t0 + Duration::from_secs(3))
            .is_empty(),
        "and only the first"
    );
}

#[test]
fn a_forgotten_wallet_is_due_at_once() {
    let mut schedule = TxoReconcileSchedule::default();
    let t0 = Instant::now();
    assert_eq!(schedule.due_wallets(true, 1, [A], t0), vec![A]);
    run(&mut schedule, &[A], t0);
    schedule.forget(&A);
    assert_eq!(
        schedule.due_wallets(true, 1, [A], t0 + Duration::from_secs(1)),
        vec![A],
        "a re-added wallet is due at once"
    );
}

#[test]
fn a_run_finishing_after_its_wallet_was_forgotten_restores_no_cadence() {
    // The wallet is removed mid-run; the host stops the run and still
    // reports it as having gone ahead. The same wallet id, re-added
    // while SPV stays steady, must not wait out the old run's cadence.
    let mut schedule = TxoReconcileSchedule::default();
    let t0 = Instant::now();
    let second = Duration::from_secs(1);
    assert_eq!(schedule.due_wallets(true, 1, [A], t0), vec![A]);
    assert!(schedule.try_begin(A, t0));
    schedule.forget(&A);
    assert!(
        !schedule.try_begin(A, t0 + second),
        "the old run holds the wallet until it exits"
    );
    assert!(schedule.due_wallets(true, 1, [A], t0 + second).is_empty());
    schedule.finish(&A, TxoReconcileFinish::Ran, t0 + 2 * second);
    assert_eq!(
        schedule.due_wallets(true, 1, [A], t0 + 3 * second),
        vec![A],
        "the forgotten lifecycle's finish brought no history back"
    );
    assert!(schedule.try_begin(A, t0 + 3 * second));
    schedule.finish(&A, TxoReconcileFinish::Ran, t0 + 4 * second);
    assert!(
        schedule
            .due_wallets(true, 1, [A], t0 + 5 * second)
            .is_empty(),
        "the new lifecycle's own run restarts its cadence"
    );
}

fn reconciler() -> TxoReconciler {
    reconciler_over(WalletManager::<PlatformWalletInfo>::new(
        dashcore::Network::Testnet,
    ))
}

fn reconciler_over(wallet_manager: WalletManager<PlatformWalletInfo>) -> TxoReconciler {
    let wallet_manager = Arc::new(RwLock::new(wallet_manager));
    let spv = Arc::new(SpvRuntime::new(
        Arc::clone(&wallet_manager),
        Arc::new(PlatformEventManager::new(Vec::new())),
    ));
    TxoReconciler {
        schedule: Arc::default(),
        spv,
        wallet_manager,
        wallets: Arc::new(ArcSwap::from_pointee(BTreeMap::new())),
        sync_fault: Arc::new(AtomicBool::new(false)),
    }
}

#[tokio::test]
async fn a_stopped_client_schedules_nothing_and_refuses_a_run() {
    let reconciler = reconciler();
    assert!(reconciler.due_wallets().await.is_empty());
    assert_eq!(
        reconciler.begin(&A).await,
        Err(TxoReconcileSkip::NotSteadyState)
    );
    assert_eq!(
        reconciler.begin(&A).await,
        Err(TxoReconcileSkip::NotSteadyState),
        "a refused run releases its claim"
    );
}

#[tokio::test]
async fn a_granted_claim_holds_until_finish() {
    let reconciler = reconciler();
    assert!(lock_schedule(&reconciler.schedule).try_begin(A, Instant::now()));
    assert_eq!(
        reconciler.begin(&A).await,
        Err(TxoReconcileSkip::AlreadyRunning)
    );
    reconciler.finish(&A, TxoReconcileFinish::Ran);
    assert_eq!(
        reconciler.begin(&A).await,
        Err(TxoReconcileSkip::NotSteadyState)
    );
}

#[tokio::test]
async fn a_begin_dropped_mid_gate_releases_its_claim() {
    let reconciler = reconciler();
    {
        let mut blocked = pin!(reconciler.claim_across(&A, pending()));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(blocked.as_mut().poll(&mut cx).is_pending());
        assert!(
            !lock_schedule(&reconciler.schedule).try_begin(A, Instant::now()),
            "the gate is awaited holding the claim"
        );
    }
    assert!(
        lock_schedule(&reconciler.schedule).try_begin(A, Instant::now()),
        "dropping the blocked begin released it"
    );
}

#[tokio::test]
async fn only_a_gate_that_passes_hands_the_claim_over() {
    let reconciler = reconciler();
    assert_eq!(
        reconciler
            .claim_across(&A, async { Err(TxoReconcileSkip::WalletBehindTip) })
            .await,
        Err(TxoReconcileSkip::WalletBehindTip)
    );
    let claim_tip = || {
        lock_schedule(&reconciler.schedule)
            .in_flight
            .get(&A)
            .map(|claim| claim.tip)
    };
    assert!(
        reconciler.claim_across(&A, async { Ok(TIP) }).await.is_ok(),
        "the refusal released its claim"
    );
    assert_eq!(claim_tip(), Some(TIP), "the claim keeps the gate's tip");
    assert_eq!(
        reconciler.claim_across(&A, async { Ok(TIP + 1) }).await,
        Err(TxoReconcileSkip::AlreadyRunning),
        "the granted claim outlives the begin that took it"
    );
    assert_eq!(claim_tip(), Some(TIP), "a refused claim leaves the tip");
    reconciler.finish(&A, TxoReconcileFinish::Ran);
    assert!(reconciler
        .claim_across(&A, async { Ok(TIP + 1) })
        .await
        .is_ok());
    assert_eq!(claim_tip(), Some(TIP + 1));
}

/// A run reads at most its budget of pages, heal and classify pages
/// alike, then gets no read at all; the next run has a new budget.
#[tokio::test]
async fn a_run_reads_at_most_its_page_budget() {
    let reconciler = reconciler();
    assert!(reconciler.claim_without_gate(&A, TIP).is_some());
    for _ in 0..TXO_RECONCILE_PAGE_BUDGET / 2 {
        drop(page(reconciler.heal_page_held(&A, 10).await));
        drop(classify(&reconciler, &A, &[]).await);
    }
    assert!(
        !reconciler.classify_page_applied(&A, Some(b"x")),
        "the last page leaves nothing to read"
    );
    assert!(matches!(
        reconciler.heal_page_held(&A, 10).await,
        Some(TxoReconcileRead::BudgetSpent)
    ));
    assert!(matches!(
        reconciler.classify_held(&A, &[]).await,
        Some(TxoReconcileRead::BudgetSpent)
    ));
    assert!(
        !holds_engine(&reconciler, &A),
        "a refused read holds nothing"
    );
    reconciler.finish(&A, TxoReconcileFinish::Ran);

    assert!(reconciler.claim_without_gate(&A, TIP).is_some());
    drop(page(reconciler.heal_page_held(&A, 10).await));
    reconciler.finish(&A, TxoReconcileFinish::Ran);
}

/// A wallet whose engine holds three coins.
async fn wallet_with_three_coins() -> (WalletManager<PlatformWalletInfo>, WalletId) {
    wallet_with_coins(3).await
}

/// A wallet whose engine holds `count` coins.
async fn wallet_with_coins(count: u8) -> (WalletManager<PlatformWalletInfo>, WalletId) {
    let mut ctx = TestWalletContext::new_random();
    let script = ctx.receive_address.script_pubkey();
    for seed in 51u8..51 + count {
        assert!(
            ctx.check_transaction(&funding(script.clone(), seed, 3_000), in_block(100_000))
                .await
                .is_relevant
        );
    }
    manager_with(ctx)
}

/// One heal page of one row, held; the row's outpoint and whether more
/// follow.
async fn heal_one(reconciler: &TxoReconciler, wallet_id: &WalletId) -> (OutPoint, bool) {
    let ((rows, has_more), held) = page(reconciler.heal_page_held(wallet_id, 1).await);
    drop(held);
    (rows[0].0.outpoint, has_more)
}

/// Each run starts where the last page its host reported applied left
/// off: a heal page read but not applied is read again, the heal pass's
/// end moves the wallet to the classify pass, the host's store cursor
/// comes back as it was given, and the classify pass's end starts a new
/// cycle.
#[tokio::test]
async fn the_next_run_resumes_after_the_last_applied_page() {
    let (wm, wallet_id) = wallet_with_three_coins().await;
    let reconciler = reconciler_over(wm);
    let start = |reconciler: &TxoReconciler| {
        reconciler
            .claim_without_gate(&wallet_id, TIP)
            .expect("claimed")
            .start
    };

    assert_eq!(
        start(&reconciler),
        TxoReconcileStart::Heal { resumed: false }
    );
    let (first, _) = heal_one(&reconciler, &wallet_id).await;
    assert!(reconciler.heal_page_applied(&wallet_id));
    let (second, _) = heal_one(&reconciler, &wallet_id).await;
    assert_ne!(first, second, "the run moved past the applied page");
    reconciler.finish(&wallet_id, TxoReconcileFinish::Ran);

    assert_eq!(
        start(&reconciler),
        TxoReconcileStart::Heal { resumed: true }
    );
    assert_eq!(
        heal_one(&reconciler, &wallet_id).await,
        (second, true),
        "the page not reported applied is read again"
    );
    assert!(reconciler.heal_page_applied(&wallet_id));
    let (_, more) = heal_one(&reconciler, &wallet_id).await;
    assert!(!more, "the last heal page");
    assert!(reconciler.heal_page_applied(&wallet_id));
    reconciler.finish(&wallet_id, TxoReconcileFinish::Ran);

    assert_eq!(
        start(&reconciler),
        TxoReconcileStart::Classify { after: Vec::new() }
    );
    drop(classify(&reconciler, &wallet_id, &[]).await);
    assert!(reconciler.classify_page_applied(&wallet_id, Some(b"store cursor")));
    reconciler.finish(&wallet_id, TxoReconcileFinish::Ran);

    assert_eq!(
        start(&reconciler),
        TxoReconcileStart::Classify {
            after: b"store cursor".to_vec()
        }
    );
    drop(classify(&reconciler, &wallet_id, &[]).await);
    assert!(reconciler.classify_page_applied(&wallet_id, None));
    reconciler.finish(&wallet_id, TxoReconcileFinish::Ran);

    assert_eq!(
        start(&reconciler),
        TxoReconcileStart::Heal { resumed: false }
    );
    reconciler.finish(&wallet_id, TxoReconcileFinish::Ran);
}

/// Whether the steady poll at `now` reports `wallet_id` due. The first
/// call is the rising edge into steady state.
fn due_at(reconciler: &TxoReconciler, wallet_id: &WalletId, now: Instant) -> bool {
    lock_schedule(&reconciler.schedule)
        .due_wallets(true, 1, [*wallet_id], now)
        .contains(wallet_id)
}

fn due_now(reconciler: &TxoReconciler, wallet_id: &WalletId) -> bool {
    due_at(reconciler, wallet_id, Instant::now())
}

/// One run as a host does it: heal pages of one row each until the heal
/// pass ends, then the classify pass as one store page (its last), each
/// page applied, until the cycle ends or the budget does; then finish
/// as ran. Adds the outpoints it healed to `healed`; returns whether
/// the classify pass ran, which ends the cycle.
async fn host_run(
    reconciler: &TxoReconciler,
    wallet_id: &WalletId,
    healed: &mut std::collections::BTreeSet<OutPoint>,
) -> bool {
    let run = reconciler
        .claim_without_gate(wallet_id, TIP)
        .expect("claimed");
    let mut healing = matches!(run.start, TxoReconcileStart::Heal { .. });
    let mut classified = false;
    loop {
        let may_continue = if healing {
            let Some(TxoReconcileRead::Page((rows, more), held)) =
                reconciler.heal_page_held(wallet_id, 1).await
            else {
                break;
            };
            drop(held);
            healed.extend(rows.iter().map(|(row, _)| row.outpoint));
            healing = more;
            reconciler.heal_page_applied(wallet_id)
        } else {
            let Some(TxoReconcileRead::Page(_, held)) =
                reconciler.classify_held(wallet_id, &[]).await
            else {
                break;
            };
            drop(held);
            reconciler.classify_page_applied(wallet_id, None);
            classified = true;
            false
        };
        if !may_continue {
            break;
        }
    }
    reconciler.finish(wallet_id, TxoReconcileFinish::Ran);
    classified
}

/// A run that used its budget mid-cycle leaves the wallet due on the
/// next poll, with no cadence to wait out; the run that ends the cycle
/// restarts the cadence. The edge: a heal pass that exactly fills the
/// budget, whose last page's ack moves the wallet to the classify pass
/// with no budget left.
#[tokio::test]
async fn a_run_that_spends_its_budget_mid_cycle_leaves_the_wallet_due() {
    let (wm, wallet_id) = wallet_with_coins(TXO_RECONCILE_PAGE_BUDGET as u8).await;
    let reconciler = reconciler_over(wm);
    assert!(due_now(&reconciler, &wallet_id), "the rising edge");
    let mut healed = std::collections::BTreeSet::new();

    assert!(!host_run(&reconciler, &wallet_id, &mut healed).await);
    assert_eq!(healed.len(), TXO_RECONCILE_PAGE_BUDGET as usize);
    assert_eq!(
        lock_schedule(&reconciler.schedule)
            .checkpoints
            .get(&wallet_id),
        Some(&Checkpoint::Classify(Vec::new())),
        "the last heal page's ack moved the wallet to the classify pass"
    );
    assert!(
        due_now(&reconciler, &wallet_id),
        "the cycle is unfinished: due again on the next poll"
    );

    assert!(host_run(&reconciler, &wallet_id, &mut healed).await);
    let finished = Instant::now();
    assert!(
        !due_now(&reconciler, &wallet_id),
        "the cycle ended: the cadence restarted"
    );
    assert!(due_at(
        &reconciler,
        &wallet_id,
        finished + TXO_RECONCILE_CADENCE
    ));
}

/// An inventory larger than one budget is healed to its tail and the
/// store classified on consecutive polls, with no time passing; so is it
/// when the manager is recreated between two budget-spent runs, which
/// loses the in-memory checkpoint and starts a new cycle.
#[tokio::test]
async fn a_cycle_larger_than_the_budget_finishes_on_consecutive_polls() {
    let coins = TXO_RECONCILE_PAGE_BUDGET as u8 + 4;
    let (wm, wallet_id) = wallet_with_coins(coins).await;
    let reconciler = reconciler_over(wm);
    assert!(due_now(&reconciler, &wallet_id));
    let mut healed = std::collections::BTreeSet::new();
    assert!(!host_run(&reconciler, &wallet_id, &mut healed).await);
    assert!(due_now(&reconciler, &wallet_id), "the heal pass continues");
    assert!(host_run(&reconciler, &wallet_id, &mut healed).await);
    assert_eq!(healed.len(), coins as usize, "every coin, the tail too");
    assert!(!due_now(&reconciler, &wallet_id), "the cycle is over");

    // The manager recreated after a budget-spent run: same engine, a
    // fresh schedule.
    let reconciler = TxoReconciler {
        schedule: Arc::default(),
        ..reconciler
    };
    assert!(due_now(&reconciler, &wallet_id));
    let mut healed = std::collections::BTreeSet::new();
    assert!(!host_run(&reconciler, &wallet_id, &mut healed).await);
    let recreated = TxoReconciler {
        schedule: Arc::default(),
        ..reconciler
    };
    assert!(
        due_now(&recreated, &wallet_id),
        "a new process: due at once"
    );
    let mut healed = std::collections::BTreeSet::new();
    let mut polls = 0;
    while due_now(&recreated, &wallet_id) {
        polls += 1;
        assert!(polls <= 2, "the new cycle finishes in two runs");
        host_run(&recreated, &wallet_id, &mut healed).await;
    }
    assert_eq!(polls, 2);
    assert_eq!(healed.len(), coins as usize, "every coin, the tail too");
}

/// How a run ended decides when its wallet is due again: a deferred run
/// leaves it due, a run that went ahead (its cycle over) restarts the
/// cadence at its finish, and one that did not go ahead keeps its
/// claim's stamp.
#[test]
fn the_finish_outcome_says_when_the_wallet_is_due_again() {
    let mut schedule = TxoReconcileSchedule::default();
    let t0 = Instant::now();
    let second = Duration::from_secs(1);
    let minutes = |m: u64| Duration::from_secs(60 * m);
    assert_eq!(schedule.due_wallets(true, 1, [A], t0), vec![A]);

    assert!(schedule.try_begin(A, t0));
    schedule.finish(&A, TxoReconcileFinish::Deferred, t0 + second);
    assert_eq!(
        schedule.due_wallets(true, 1, [A], t0 + 2 * second),
        vec![A],
        "deferred: due on the next poll"
    );

    let ran = t0 + 3 * second;
    assert!(schedule.try_begin(A, ran));
    schedule.finish(&A, TxoReconcileFinish::Ran, ran + minutes(5));
    assert!(schedule
        .due_wallets(true, 1, [A], ran + TXO_RECONCILE_CADENCE)
        .is_empty());
    assert_eq!(
        schedule.due_wallets(true, 1, [A], ran + minutes(5) + TXO_RECONCILE_CADENCE),
        vec![A],
        "ran: the cadence restarts at the finish"
    );

    let claimed = ran + minutes(5) + TXO_RECONCILE_CADENCE;
    assert!(schedule.try_begin(A, claimed));
    schedule.finish(&A, TxoReconcileFinish::NotRun, claimed + minutes(5));
    assert!(schedule
        .due_wallets(true, 1, [A], claimed + second)
        .is_empty());
    assert_eq!(
        schedule.due_wallets(true, 1, [A], claimed + TXO_RECONCILE_CADENCE),
        vec![A],
        "not run: the claim's stamp stands"
    );
}

/// A begin refused because SPV is not steady leaves the wallet due, so a
/// new steady session runs it on its next poll rather than a cadence
/// later; any other refusal keeps the claim's stamp.
#[tokio::test]
async fn a_begin_refused_for_no_steady_state_leaves_the_wallet_due() {
    let reconciler = reconciler();
    assert!(due_now(&reconciler, &A), "a new steady session");
    assert_eq!(
        reconciler.begin(&A).await,
        Err(TxoReconcileSkip::NotSteadyState),
        "the client is not running yet"
    );
    assert!(
        due_now(&reconciler, &A),
        "the steady poll reports the wallet due"
    );

    assert_eq!(
        reconciler
            .claim_across(&A, async { Err(TxoReconcileSkip::WalletBehindTip) })
            .await,
        Err(TxoReconcileSkip::WalletBehindTip)
    );
    assert!(
        !due_now(&reconciler, &A),
        "another refusal restarts the cadence"
    );
}

/// A begin that arrives after the wallet's removal is refused as
/// unknown and leaves no stamp, so a wallet re-added under the same id
/// within the same steady session is due on the next poll, not a
/// cadence later.
#[tokio::test]
async fn a_begin_refused_for_an_unknown_wallet_leaves_a_re_added_wallet_due() {
    let reconciler = reconciler();
    assert!(due_now(&reconciler, &A), "a new steady session");

    // Removed: the manager forgets the wallet's cadence.
    lock_schedule(&reconciler.schedule).forget(&A);
    assert_eq!(
        reconciler
            .claim_across(&A, async { Err(TxoReconcileSkip::WalletUnknown) })
            .await,
        Err(TxoReconcileSkip::WalletUnknown),
        "a begin racing the removal"
    );

    // Re-added under the same id, with no new steady-state edge.
    assert!(
        due_now(&reconciler, &A),
        "the re-added wallet is due on the same session's next poll"
    );
}

/// A page reported applied moves nothing when it is not the kind of
/// page the run last read, when the store cursor is too long to keep,
/// or once the wallet was removed; and removing the wallet drops its
/// checkpoint.
#[tokio::test]
async fn only_an_applied_page_of_a_live_wallet_moves_its_checkpoint() {
    let (wm, wallet_id) = wallet_with_three_coins().await;
    let reconciler = reconciler_over(wm);
    let checkpoint = |reconciler: &TxoReconciler| {
        lock_schedule(&reconciler.schedule)
            .checkpoints
            .get(&wallet_id)
            .cloned()
    };
    assert!(reconciler.claim_without_gate(&wallet_id, TIP).is_some());
    drop(classify(&reconciler, &wallet_id, &[]).await);
    reconciler.heal_page_applied(&wallet_id);
    assert_eq!(checkpoint(&reconciler), None, "not a heal page");
    drop(classify(&reconciler, &wallet_id, &[]).await);
    reconciler.classify_page_applied(&wallet_id, Some(&[0u8; TXO_RECONCILE_STORE_CURSOR_MAX + 1]));
    assert_eq!(checkpoint(&reconciler), None, "too long to keep");
    heal_one(&reconciler, &wallet_id).await;
    assert!(reconciler.heal_page_applied(&wallet_id));
    assert!(matches!(checkpoint(&reconciler), Some(Checkpoint::Heal(_))));

    lock_schedule(&reconciler.schedule).forget(&wallet_id);
    assert_eq!(checkpoint(&reconciler), None, "removal drops it");
    heal_one(&reconciler, &wallet_id).await;
    reconciler.heal_page_applied(&wallet_id);
    assert_eq!(
        checkpoint(&reconciler),
        None,
        "a removed wallet's run records nothing"
    );
    reconciler.finish(&wallet_id, TxoReconcileFinish::Ran);
}

/// The ChainLock the fork tests park on the wallet.
const CHAIN_LOCKED: u32 = 100_010;

/// A wallet with three coins, each spent by a mined record: one block
/// below the ChainLock, at it, and one block above it. The ChainLock is
/// parked on the wallet without the promotion pass, which in a default
/// build (`keep-finalized-transactions` off) would drop the records it
/// covers.
async fn wallet_with_three_spent_coins() -> (
    WalletManager<PlatformWalletInfo>,
    WalletId,
    Vec<OutpointOwnershipQuery>,
) {
    let mut ctx = TestWalletContext::new_random();
    let script = ctx.receive_address.script_pubkey();
    let mut queries = Vec::new();
    for (seed, spender_height) in [
        (31u8, CHAIN_LOCKED - 1),
        (32, CHAIN_LOCKED),
        (33, CHAIN_LOCKED + 1),
    ] {
        let funded = funding(script.clone(), seed, 7_000);
        assert!(
            ctx.check_transaction(&funded, in_block(100_000))
                .await
                .is_relevant
        );
        let coin = OutPoint {
            txid: funded.txid(),
            vout: 0,
        };
        assert!(
            ctx.check_transaction(&collateral_burn(coin), in_block(spender_height))
                .await
                .is_relevant
        );
        queries.push(query(bip44_account_0(), coin, &script));
    }
    let (mut wm, wallet_id) = manager_with(ctx);
    wm.update_wallet_last_processed_height(&wallet_id, CHAIN_LOCKED + 10);
    wm.get_wallet_info_mut(&wallet_id)
        .expect("wallet")
        .core_wallet
        .metadata
        .last_applied_chain_lock = Some(ChainLock::dummy(CHAIN_LOCKED));
    (wm, wallet_id, queries)
}

/// A fork at the ChainLock, as dash-spv's `handle_fork` runs it: the
/// write lock, then `truncate_above`.
fn spawn_fork(reconciler: &TxoReconciler) -> tokio::task::JoinHandle<()> {
    let engine = Arc::clone(&reconciler.wallet_manager);
    tokio::spawn(async move {
        engine
            .write()
            .await
            .truncate_above(CHAIN_LOCKED)
            .expect("a fork at the ChainLock is followed");
    })
}

/// How long a test waits to see that a fork has NOT gone ahead. A fork
/// that could go ahead would do so at once; one that cannot never
/// does, however long this is.
const BLOCKED: Duration = Duration::from_millis(50);
/// How long a test waits for a fork it expects to finish.
const PROCEEDS: Duration = Duration::from_secs(10);

/// Classify under the run's claim, keeping the held verdicts.
async fn classify(
    reconciler: &TxoReconciler,
    wallet_id: &WalletId,
    queries: &[OutpointOwnershipQuery],
) -> (Vec<OutpointClass>, TxoReconcileHeldVerdicts) {
    page(reconciler.classify_held(wallet_id, queries).await)
}

/// A held read's page; the wallet holds a run claim with budget left.
fn page<T>(read: Option<TxoReconcileRead<T>>) -> (T, TxoReconcileHeldVerdicts) {
    match read.expect("the wallet holds a run claim") {
        TxoReconcileRead::Page(page, held) => (page, held),
        TxoReconcileRead::BudgetSpent => panic!("the run has budget left"),
    }
}

fn holds_engine(reconciler: &TxoReconciler, wallet_id: &WalletId) -> bool {
    lock_schedule(&reconciler.schedule).in_flight[wallet_id]
        .held
        .as_ref()
        .is_some_and(|slot| slot.lock().expect("slot").is_some())
}

#[tokio::test]
async fn a_classification_needs_the_runs_claim() {
    let reconciler = reconciler();
    assert!(reconciler.classify_held(&A, &[]).await.is_none());
    assert!(reconciler.claim_without_gate(&A, TIP).is_some());
    let (classes, held) = classify(&reconciler, &A, &[]).await;
    assert!(classes.is_empty());
    assert!(holds_engine(&reconciler, &A));
    drop(held);
    assert!(
        !holds_engine(&reconciler, &A),
        "dropping the verdicts released the guard"
    );
    reconciler.finish(&A, TxoReconcileFinish::Ran);
}

/// A heal page is held like a classification: it needs the run's claim,
/// and a fork waits until the host has written the page.
#[tokio::test]
async fn a_fork_waits_until_a_held_heal_page_is_released() {
    let (wm, wallet_id, _) = wallet_with_three_spent_coins().await;
    let reconciler = reconciler_over(wm);
    assert!(reconciler.heal_page_held(&wallet_id, 10).await.is_none());
    assert!(reconciler.claim_without_gate(&wallet_id, TIP).is_some());

    let (_, held) = page(reconciler.heal_page_held(&wallet_id, 10).await);
    assert!(holds_engine(&reconciler, &wallet_id));
    let mut fork = spawn_fork(&reconciler);
    assert!(
        timeout(BLOCKED, &mut fork).await.is_err(),
        "the fork waits while the heal page is held"
    );

    drop(held);
    timeout(PROCEEDS, fork)
        .await
        .expect("the fork proceeds once the page is released")
        .expect("fork task");
    reconciler.finish(&wallet_id, TxoReconcileFinish::Ran);
}

/// A provisional claim that a stray finish released while its gate
/// waited leaves the next run's claim alone, whether it is handed over
/// or dropped.
#[test]
fn a_released_provisional_claim_leaves_the_next_claim_alone() {
    let schedule = Mutex::new(TxoReconcileSchedule::default());
    let claim_tip = || {
        lock_schedule(&schedule)
            .in_flight
            .get(&A)
            .map(|claim| claim.tip)
    };

    let stale = ProvisionalClaim::take(&schedule, A, Instant::now()).expect("claimed");
    lock_schedule(&schedule).finish(&A, TxoReconcileFinish::NotRun, Instant::now());
    assert!(lock_schedule(&schedule).try_begin(A, Instant::now()));
    stale.hand_over(TIP);
    assert_eq!(claim_tip(), Some(0), "the new claim keeps its own tip");

    lock_schedule(&schedule).finish(&A, TxoReconcileFinish::NotRun, Instant::now());
    let stale = ProvisionalClaim::take(&schedule, A, Instant::now()).expect("claimed");
    lock_schedule(&schedule).finish(&A, TxoReconcileFinish::NotRun, Instant::now());
    assert!(lock_schedule(&schedule).try_begin(A, Instant::now()));
    drop(stale);
    assert_eq!(claim_tip(), Some(0), "the new claim is still in flight");
}

/// A heal page counts confirmations to the run's own tip, capped by the
/// engine's processed height under the page's guard: the host passes
/// no height to inflate, and a fork between pages lowers the next
/// page's.
#[tokio::test]
async fn a_heal_page_is_measured_against_the_runs_tip_and_the_engine() {
    const FUNDED: u32 = 100_000;
    let deep = FUNDED + TXO_RECONCILE_MIN_CONFIRMATIONS - 1;
    let mut ctx = TestWalletContext::new_random();
    let funded = funding(ctx.receive_address.script_pubkey(), 41, 9_000);
    assert!(
        ctx.check_transaction(&funded, in_block(FUNDED))
            .await
            .is_relevant
    );
    let (mut wm, wallet_id) = manager_with(ctx);
    wm.update_wallet_last_processed_height(&wallet_id, deep);
    let reconciler = reconciler_over(wm);
    type HealRead = TxoReconcileRead<(Vec<(WalletUtxoRow, TxoHealVerdict)>, bool)>;
    let verdict = |read: Option<HealRead>| {
        let ((rows, _), held) = page(read);
        drop(held);
        assert_eq!(rows.len(), 1);
        rows[0].1
    };

    assert!(reconciler
        .claim_without_gate(&wallet_id, deep - 1)
        .is_some());
    assert_eq!(
        verdict(reconciler.heal_page_held(&wallet_id, 10).await),
        TxoHealVerdict::Immature,
        "the run's tip caps the depth, whatever the engine processed"
    );
    reconciler.finish(&wallet_id, TxoReconcileFinish::Ran);

    assert!(reconciler.claim_without_gate(&wallet_id, TIP).is_some());
    assert_eq!(
        verdict(reconciler.heal_page_held(&wallet_id, 10).await),
        TxoHealVerdict::Eligible,
        "deep enough at the engine's processed height"
    );
    reconciler
        .wallet_manager
        .write()
        .await
        .truncate_above(FUNDED + 50)
        .expect("no ChainLock in the way");
    assert_eq!(
        verdict(reconciler.heal_page_held(&wallet_id, 10).await),
        TxoHealVerdict::Immature,
        "the fork lowered the height the next page is measured against"
    );
    reconciler.finish(&wallet_id, TxoReconcileFinish::Ran);
}

/// The race the guard closes: verdicts read, then a fork drops a
/// spender and restores its coin before the host writes them, with no
/// persistence round for the host's fences to see. The fork now waits
/// for the write.
#[tokio::test]
async fn a_fork_waits_until_the_held_verdicts_are_released() {
    use OutpointClass::{KnownUncredited, Unknown, Unspent};
    let (wm, wallet_id, queries) = wallet_with_three_spent_coins().await;
    let reconciler = reconciler_over(wm);
    assert!(reconciler.claim_without_gate(&wallet_id, TIP).is_some());

    let (classes, held) = classify(&reconciler, &wallet_id, &queries).await;
    assert_eq!(
        classes,
        vec![KnownUncredited, KnownUncredited, Unknown],
        "a spender above the ChainLock earns no verdict"
    );
    let mut fork = spawn_fork(&reconciler);
    assert!(
        timeout(BLOCKED, &mut fork).await.is_err(),
        "the fork waits while the verdicts are held"
    );

    drop(held);
    timeout(PROCEEDS, fork)
        .await
        .expect("the fork proceeds once they are released")
        .expect("fork task");
    let wm = reconciler.wallet_manager.read().await;
    assert_eq!(
        classify_outpoints(&wm, &wallet_id, &queries),
        vec![KnownUncredited, KnownUncredited, Unspent],
        "the fork restored the coin whose spender sat above the ChainLock"
    );
}

#[tokio::test]
async fn finishing_the_run_releases_its_held_verdicts() {
    let (wm, wallet_id, queries) = wallet_with_three_spent_coins().await;
    let reconciler = reconciler_over(wm);
    assert!(reconciler.claim_without_gate(&wallet_id, TIP).is_some());
    let (_, held) = classify(&reconciler, &wallet_id, &queries).await;
    let mut fork = spawn_fork(&reconciler);
    assert!(timeout(BLOCKED, &mut fork).await.is_err());

    reconciler.finish(&wallet_id, TxoReconcileFinish::Ran);
    timeout(PROCEEDS, fork)
        .await
        .expect("the fork proceeds once the run finished")
        .expect("fork task");
    drop(held);
}

/// Shutdown's release waits for the event source: while SPV stop runs,
/// a heal page the host may still be writing keeps its guard, and only
/// a stop that succeeded lets it go — after which no fork can land.
#[tokio::test]
async fn a_held_page_is_released_only_after_spv_stopped() {
    let (wm, wallet_id, _) = wallet_with_three_spent_coins().await;
    let reconciler = reconciler_over(wm);
    assert!(reconciler.claim_without_gate(&wallet_id, TIP).is_some());
    let (_, held) = page(reconciler.heal_page_held(&wallet_id, 10).await);

    let stopped = release_txo_holds_after_stop(&reconciler.schedule, async {
        assert!(
            holds_engine(&reconciler, &wallet_id),
            "the page stays guarded while SPV stops"
        );
        Ok::<(), &str>(())
    })
    .await;
    assert_eq!(stopped, Ok(()));
    assert!(
        !holds_engine(&reconciler, &wallet_id),
        "a clean stop releases the guard the host still holds"
    );
    timeout(PROCEEDS, spawn_fork(&reconciler))
        .await
        .expect("teardown's writers are not held off")
        .expect("fork task");
    drop(held);
    reconciler.finish(&wallet_id, TxoReconcileFinish::Ran);
}

/// A failed or timed-out SPV stop leaves SPV work live, so the guard of
/// a page the host may still be writing stays held: a fork waits for the
/// host's own release, as it would outside teardown.
#[tokio::test]
async fn a_failed_spv_stop_leaves_a_held_page_guarded() {
    let (wm, wallet_id, _) = wallet_with_three_spent_coins().await;
    let reconciler = reconciler_over(wm);
    assert!(reconciler.claim_without_gate(&wallet_id, TIP).is_some());
    let (_, held) = page(reconciler.heal_page_held(&wallet_id, 10).await);

    let stopped = release_txo_holds_after_stop(&reconciler.schedule, async {
        Err::<(), _>("SPV teardown timed out")
    })
    .await;
    assert_eq!(stopped, Err("SPV teardown timed out"));
    assert!(
        holds_engine(&reconciler, &wallet_id),
        "a failed stop releases nothing"
    );
    let mut fork = spawn_fork(&reconciler);
    assert!(
        timeout(BLOCKED, &mut fork).await.is_err(),
        "a fork still waits for the host's write"
    );

    drop(held);
    timeout(PROCEEDS, fork)
        .await
        .expect("the fork proceeds once the host released the page")
        .expect("fork task");
    reconciler.finish(&wallet_id, TxoReconcileFinish::Ran);
}

/// The manager's shutdown, with an SPV client that never started (its
/// stop succeeds at once), releases a guard the host never dropped, so
/// the teardown's writers are not held off.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_with_a_stopped_spv_releases_a_held_page() {
    let (manager, wallet_id) = crate::test_support::test_platform_wallet_manager().await;
    let reconciler = manager.txo_reconciler();
    assert!(reconciler.claim_without_gate(&wallet_id, TIP).is_some());
    let (_, held) = page(reconciler.heal_page_held(&wallet_id, 10).await);
    assert!(holds_engine(&reconciler, &wallet_id));

    let report = timeout(PROCEEDS, manager.shutdown())
        .await
        .expect("shutdown is not held off by the host's guard");
    assert_eq!(
        report.per_worker.get(&crate::manager::WalletWorker::Spv),
        Some(&dash_async::WorkerStatus::Ok),
        "{report:?}"
    );
    assert!(
        !holds_engine(&reconciler, &wallet_id),
        "the stopped SPV let shutdown release the guard"
    );
    let writer = timeout(PROCEEDS, reconciler.wallet_manager.write())
        .await
        .expect("an engine writer goes ahead after shutdown");
    drop(writer);
    drop(held);
    reconciler.finish(&wallet_id, TxoReconcileFinish::NotRun);
}

/// The store keeps a verdict after the guard is gone, so a spend counts
/// only once a ChainLock covers its block: no fork can drop it then. A
/// wallet with no ChainLock yet has no final spends at all, and a spend
/// above the ChainLock earns its verdict once the next one reaches it.
#[tokio::test]
async fn a_spend_counts_once_a_chain_lock_covers_its_block() {
    use OutpointClass::{KnownUncredited, Unknown};
    let (mut wm, wallet_id, queries) = wallet_with_three_spent_coins().await;
    let lock_at = |wm: &mut WalletManager<PlatformWalletInfo>, height: Option<u32>| {
        wm.get_wallet_info_mut(&wallet_id)
            .expect("wallet")
            .core_wallet
            .metadata
            .last_applied_chain_lock = height.map(ChainLock::dummy);
    };
    lock_at(&mut wm, None);
    assert_eq!(
        classify_outpoints(&wm, &wallet_id, &queries),
        vec![Unknown; 3]
    );
    lock_at(&mut wm, Some(CHAIN_LOCKED));
    assert_eq!(
        classify_outpoints(&wm, &wallet_id, &queries),
        vec![KnownUncredited, KnownUncredited, Unknown]
    );
    lock_at(&mut wm, Some(CHAIN_LOCKED + 1));
    assert_eq!(
        classify_outpoints(&wm, &wallet_id, &queries),
        vec![KnownUncredited; 3]
    );
}

/// tokio's `RwLock` queues a reader behind a waiting writer. A run that
/// asked for its next page while still holding the last one would wait
/// behind a fork that waits for it. A guard the host failed to release
/// is released first, so the fork goes ahead and the next page sees its
/// outcome; the stale verdicts' later drop is harmless.
#[tokio::test]
async fn the_next_page_does_not_deadlock_behind_a_waiting_fork() {
    use OutpointClass::{KnownUncredited, Unspent};
    let (wm, wallet_id, queries) = wallet_with_three_spent_coins().await;
    let reconciler = reconciler_over(wm);
    assert!(reconciler.claim_without_gate(&wallet_id, TIP).is_some());
    let (_, stale) = classify(&reconciler, &wallet_id, &queries).await;
    let mut fork = spawn_fork(&reconciler);
    assert!(timeout(BLOCKED, &mut fork).await.is_err());

    let (next, held) = timeout(PROCEEDS, classify(&reconciler, &wallet_id, &queries))
        .await
        .expect("the next page is classified, not deadlocked");
    assert_eq!(
        next,
        vec![KnownUncredited, KnownUncredited, Unspent],
        "the queued fork went first"
    );
    timeout(PROCEEDS, fork)
        .await
        .expect("fork finished")
        .expect("fork task");
    drop(stale);
    assert!(
        holds_engine(&reconciler, &wallet_id),
        "dropping the stale verdicts leaves the new page's guard alone"
    );
    drop(held);
    assert!(!holds_engine(&reconciler, &wallet_id));
}

/// A classification that waits for the engine across its run's finish
/// and a new begin does not hand its guard to the new run.
#[tokio::test]
async fn a_classification_outliving_its_claim_holds_nothing() {
    let reconciler = reconciler();
    assert!(reconciler.claim_without_gate(&A, TIP).is_some());
    let writer = Arc::clone(&reconciler.wallet_manager).write_owned().await;
    let mut waiting = pin!(reconciler.classify_held(&A, &[]));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(waiting.as_mut().poll(&mut cx).is_pending());

    reconciler.finish(&A, TxoReconcileFinish::Ran);
    assert!(
        reconciler.claim_without_gate(&A, TIP).is_some(),
        "a new run for the wallet"
    );
    drop(writer);
    assert!(
        timeout(PROCEEDS, waiting)
            .await
            .expect("classified")
            .is_none(),
        "the old run's claim is gone"
    );
    assert!(!holds_engine(&reconciler, &A), "the new run holds no guard");
}
