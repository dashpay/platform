use super::*;
use crate::test_support::{empty_manager as make_manager, NoopTestPersister as NoopPersister};

use key_wallet::mnemonic::Mnemonic;
use key_wallet::Network;

use crate::PlatformWalletManager;

const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
     abandon abandon abandon abandon abandon about";

async fn register_test_wallet(manager: &Arc<PlatformWalletManager<NoopPersister>>) -> WalletId {
    let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap();
    let seed_bytes = mnemonic.to_seed("");
    let wallet = manager.seeded_wallet(Network::Testnet, &seed_bytes).await;
    wallet.wallet_id()
}

#[tokio::test]
async fn recurring_pass_syncs_every_wallet_including_zero_token_identities() {
    let manager = make_manager();
    let wallet_id = register_test_wallet(&manager).await;

    assert_eq!(manager.identity_sync().try_queue_depth().unwrap_or(0), 0);

    let summary = manager.dashpay_sync().sync_now().await;

    assert!(summary.wallet_results.contains_key(&wallet_id));
    assert_eq!(summary.success_count(), 1);
    assert_eq!(summary.error_count(), 0);
    assert!(manager.dashpay_sync().last_sync_unix_seconds().is_some());
}

#[tokio::test]
async fn sync_now_is_reentrant_safe() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    assert!(mgr
        .control
        .is_syncing
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok());

    let summary = mgr.sync_now().await;
    assert!(summary.is_empty());

    mgr.control.is_syncing.store(false, Ordering::Release);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quiesce_blocks_until_in_flight_pass_drains() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    let holder = Arc::clone(&mgr);
    let pass = tokio::spawn(async move {
        assert!(holder
            .control
            .is_syncing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok());
        tokio::time::sleep(Duration::from_millis(200)).await;
        holder.control.is_syncing.store(false, Ordering::Release);
    });

    while !mgr.is_syncing() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    let quiesce_fut = mgr.quiesce();
    tokio::pin!(quiesce_fut);

    tokio::select! {
        _ = &mut quiesce_fut => panic!("quiesce returned while a pass was in flight"),
        _ = tokio::time::sleep(Duration::from_millis(50)) => {}
    }
    assert!(mgr.is_syncing());

    tokio::time::timeout(Duration::from_secs(2), &mut quiesce_fut)
        .await
        .expect("quiesce did not return after the pass drained");

    assert!(!mgr.control.quiescing.is_closed());
    assert!(!mgr.is_syncing());
    pass.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quiesce_within_times_out_and_leaves_gate_up_when_pass_never_drains() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    assert!(mgr
        .control
        .is_syncing
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok());

    let drained = tokio::time::timeout(
        Duration::from_secs(2),
        mgr.quiesce_within(Duration::from_millis(100)),
    )
    .await
    .expect("bounded quiesce must return at its deadline");
    assert!(!drained);
    assert!(mgr.control.quiescing.is_closed());

    mgr.control.is_syncing.store(false, Ordering::Release);
    assert!(mgr.quiesce().await);
    assert!(!mgr.control.quiescing.is_closed());
}

#[tokio::test]
async fn sync_now_bails_when_quiescing() {
    let manager = make_manager();
    let _wallet_id = register_test_wallet(&manager).await;
    let mgr = manager.dashpay_sync_arc();

    let gate_hold = mgr.control.quiescing.hold();

    let summary = mgr.sync_now().await;

    assert!(summary.is_empty());
    assert!(!mgr.is_syncing());
    drop(gate_hold);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stop_then_quick_start_keeps_new_loop_cancellable() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    Arc::clone(&mgr).start();
    assert!(mgr.is_running());

    mgr.stop();
    assert!(!mgr.is_running());

    Arc::clone(&mgr).start();
    assert!(mgr.is_running());

    mgr.stop();
    assert!(!mgr.is_running());
    let report = manager.shutdown().await;
    assert!(
        report.all_clean(),
        "clean shutdown after restart: {report:?}"
    );
}

#[tokio::test]
async fn interval_round_trip() {
    let manager = make_manager();
    let mgr = manager.dashpay_sync_arc();

    assert_eq!(
        mgr.interval(),
        Duration::from_secs(DEFAULT_SYNC_INTERVAL_SECS)
    );

    mgr.set_interval(Duration::from_secs(0));
    assert_eq!(mgr.interval(), Duration::from_secs(1));

    mgr.set_interval(Duration::from_secs(120));
    assert_eq!(mgr.interval(), Duration::from_secs(120));
}
