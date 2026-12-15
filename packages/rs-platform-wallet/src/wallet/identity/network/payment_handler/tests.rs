use super::*;
use dashcore::blockdata::transaction::Transaction;
use dashcore::TxIn;
use key_wallet::account::account_type::StandardAccountType;
use key_wallet::account::AccountType;
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::transaction_record::TransactionDirection;
use key_wallet::transaction_checking::{TransactionContext, TransactionType};
use key_wallet::WalletCoreBalance;
use std::sync::atomic::{AtomicBool, Ordering};

/// A `TransactionRecord` whose txid is uniquely seeded by `seed` (via a
/// distinct input outpoint). Context is irrelevant to the routing under
/// test, so it stays `Mempool`.
fn record(seed: u8) -> TransactionRecord {
    let tx = Transaction {
        version: 1,
        lock_time: 0,
        input: vec![TxIn {
            previous_output: dashcore::OutPoint::new(dashcore::Txid::from([seed; 32]), 0),
            ..Default::default()
        }],
        output: Vec::new(),
        special_transaction_payload: None,
    };
    TransactionRecord::new(
        tx,
        AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        },
        TransactionContext::Mempool,
        TransactionType::Standard,
        TransactionDirection::Outgoing,
        Vec::new(),
        Vec::new(),
        0,
    )
}

fn block_processed(
    inserted: Vec<TransactionRecord>,
    updated: Vec<TransactionRecord>,
    matured: Vec<TransactionRecord>,
) -> WalletEvent {
    WalletEvent::BlockProcessed {
        wallet_id: [0u8; 32],
        height: 1,
        chain_lock: None,
        inserted,
        updated,
        matured,
        balance: WalletCoreBalance::default(),
        account_balances: std::collections::BTreeMap::new(),
        addresses_derived: Vec::new(),
        locked_outpoints: Vec::new(),
    }
}

/// `BlockProcessed` is the path by which a payment first seen in a block
/// lands (`inserted`), and the path by which a previously-seen one is
/// re-emitted on confirmation (`updated`); both must drive the DashPay
/// incoming recorder, whose inserts are idempotent per txid. `matured` is
/// coinbase-maturity only and carries no DashPay payment, so it is
/// excluded.
#[test]
fn dashpay_payment_records_covers_block_processed_inserted_and_updated() {
    let event = block_processed(vec![record(0x01)], vec![record(0x02)], vec![record(0x03)]);
    let txids: Vec<_> = dashpay_payment_records(&event)
        .iter()
        .map(|r| r.txid)
        .collect();
    assert!(
        txids.contains(&record(0x01).txid),
        "inserted record must drive the payment hooks"
    );
    assert!(
        txids.contains(&record(0x02).txid),
        "updated (just-confirmed) record must drive the payment hooks — \
             an incoming payment first matched on confirmation lands here"
    );
    assert!(
        !txids.contains(&record(0x03).txid),
        "matured coinbase is not a DashPay payment and must be excluded"
    );
    assert_eq!(txids.len(), 2, "exactly inserted ∪ updated");
}

/// The first mempool sighting still routes its single record — that is
/// where a live incoming payment is first recorded.
#[test]
fn dashpay_payment_records_covers_transaction_detected() {
    let event = WalletEvent::TransactionDetected {
        wallet_id: [0u8; 32],
        record: Box::new(record(0x07)),
        balance: WalletCoreBalance::default(),
        account_balances: std::collections::BTreeMap::new(),
        addresses_derived: Vec::new(),
        locked_outpoints: Vec::new(),
    };
    let txids: Vec<_> = dashpay_payment_records(&event)
        .iter()
        .map(|r| r.txid)
        .collect();
    assert_eq!(txids, vec![record(0x07).txid]);
}

/// Events with no transaction records contribute nothing, and a
/// record-less, non-IS event does not drive the payment hooks.
#[test]
fn dashpay_payment_records_empty_for_non_record_events() {
    let event = WalletEvent::SyncHeightAdvanced {
        wallet_id: [0u8; 32],
        height: 42,
    };
    assert!(dashpay_payment_records(&event).is_empty());
    assert!(!drives_payment_hooks(&event));
}

/// `TransactionInstantLocked` must NOT drive the payment hooks. It
/// carries no record, so there is no incoming payment to recover from it,
/// and its one payment consequence — confirming a sent entry by txid
/// alone — belongs to the wallet-event adapter: this handler runs off the
/// lossy broadcast bus, while the adapter drains the lossless persistence
/// channel and can put the flip on the same store round as the rows that
/// justify it. Spawning a task here would take the wallet-manager write
/// lock for nothing and race a second write against that round.
#[test]
fn instant_locked_does_not_drive_payment_hooks() {
    use dashcore::ephemerealdata::instant_lock::InstantLock;
    let event = WalletEvent::TransactionInstantLocked {
        wallet_id: [0u8; 32],
        txid: dashcore::Txid::from([0x11; 32]),
        instant_lock: InstantLock::default(),
        balance: WalletCoreBalance::default(),
        account_balances: std::collections::BTreeMap::new(),
    };
    assert!(dashpay_payment_records(&event).is_empty());
    assert!(!drives_payment_hooks(&event));
}

/// `TransactionsSwept` must NOT drive the payment hooks: its payment
/// consequence — failing the losers' sent payments — belongs on the
/// wallet-event adapter's own atomic store round, because a sweep never
/// re-emits once its round is durable and a separately persisted flip
/// that failed its store would be lost for good. Spawning a hook task
/// here would race a second write against that round.
#[test]
fn transactions_swept_does_not_drive_payment_hooks() {
    let event = WalletEvent::TransactionsSwept {
        wallet_id: [0u8; 32],
        txids: vec![dashcore::Txid::from([0x21; 32])],
        superseded_by: dashcore::Txid::from([0x22; 32]),
        winner_block: None,
        released_outpoints: Vec::new(),
        balance: WalletCoreBalance::default(),
        account_balances: std::collections::BTreeMap::new(),
    };
    assert!(dashpay_payment_records(&event).is_empty());
    assert!(!drives_payment_hooks(&event));
}

/// `ChainTruncated` names dropped transactions by txid; it carries no
/// record an incoming payment could be recovered from.
#[test]
fn should_not_drive_payment_hooks_for_a_chain_truncation() {
    let event = WalletEvent::ChainTruncated {
        wallet_id: [0u8; 32],
        height: 42,
        txids: vec![dashcore::Txid::from([0x31; 32])],
        unconfirmed_txids: vec![dashcore::Txid::from([0x32; 32])],
        restored_outpoints: Vec::new(),
        balance: WalletCoreBalance::default(),
        account_balances: std::collections::BTreeMap::new(),
    };
    assert!(dashpay_payment_records(&event).is_empty());
    assert!(!drives_payment_hooks(&event));
}

/// A `BlockProcessed` that changed no records (syncing past an empty
/// block) has no payment work, so it must not spawn a hook task. Pins
/// the spawn-skip that keeps initial sync from taking the wallet-manager
/// write lock once per empty block.
#[test]
fn empty_block_processed_does_not_drive_payment_hooks() {
    let event = block_processed(Vec::new(), Vec::new(), vec![record(0x05)]);
    // `matured`-only blocks carry no DashPay payment and no inserted/
    // updated records, so there is nothing to route and nothing to spawn.
    assert!(dashpay_payment_records(&event).is_empty());
    assert!(!drives_payment_hooks(&event));
}

#[tokio::test]
async fn payment_task_quiesce_closes_admission_and_joins_in_flight_work() {
    let tasks = Arc::new(PaymentTaskTracker::new());
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    let completed = Arc::new(AtomicBool::new(false));
    let completed_by_task = Arc::clone(&completed);

    assert!(tasks.spawn(async move {
        let _ = started_tx.send(());
        let _ = release_rx.await;
        completed_by_task.store(true, Ordering::SeqCst);
    }));
    started_rx.await.expect("tracked task should start");

    let tasks_for_shutdown = Arc::clone(&tasks);
    let shutdown = tokio::spawn(async move {
        tasks_for_shutdown.quiesce().await;
    });

    while tasks.is_accepting() {
        tokio::task::yield_now().await;
    }
    assert!(!shutdown.is_finished(), "quiesce must await admitted work");

    let ran_after_close = Arc::new(AtomicBool::new(false));
    let ran_after_close_in_task = Arc::clone(&ran_after_close);
    assert!(!tasks.spawn(async move {
        ran_after_close_in_task.store(true, Ordering::SeqCst);
    }));

    release_tx
        .send(())
        .expect("tracked task should still exist");
    shutdown.await.expect("quiesce task should join");
    assert!(completed.load(Ordering::SeqCst));
    assert!(!ran_after_close.load(Ordering::SeqCst));

    // Repeated shutdown is safe and keeps admission closed.
    tasks.quiesce().await;
    assert!(!tasks.spawn(async {}));
}

/// A straggler parked at an await point must be reaped by the abort
/// escalation: `quiesce_within` stays bounded and still reports a
/// clean drain because the task verifiably terminated.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quiesce_within_aborts_await_parked_straggler_and_reports_clean() {
    let tasks = Arc::new(PaymentTaskTracker::new());
    assert!(tasks.spawn(async {
        std::future::pending::<()>().await;
    }));

    let drained = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        tasks.quiesce_within(std::time::Duration::from_millis(50)),
    )
    .await
    .expect("bounded quiesce must return");
    assert!(
        drained,
        "an await-parked task is abortable and must count as terminated"
    );
    assert!(!tasks.spawn(async {}), "admission must stay closed");
}

/// A straggler stuck in a synchronous call (no await point — an abort
/// cannot land) must NOT be silently detached: `quiesce_within`
/// returns `false` and keeps the handle tracked so a retry re-joins
/// it once the blocking call finally returns.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn quiesce_within_keeps_unabortable_straggler_tracked_and_reports_false() {
    let tasks = Arc::new(PaymentTaskTracker::new());
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    assert!(tasks.spawn(async move {
        let _ = started_tx.send(());
        // Stands in for a synchronous FFI persister call: blocks the
        // task without ever reaching an await point, so the abort in
        // `quiesce_within` cannot take effect.
        std::thread::sleep(std::time::Duration::from_millis(2500));
    }));
    started_rx.await.expect("straggler should start");

    let drained = tasks
        .quiesce_within(std::time::Duration::from_millis(50))
        .await;
    assert!(
        !drained,
        "an uninterruptible straggler must be reported non-clean"
    );

    // The handle stayed tracked: a retry joins it once the blocking
    // call returns.
    let retry = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        tasks.quiesce_within(std::time::Duration::from_secs(10)),
    )
    .await
    .expect("retry quiesce must return");
    assert!(retry, "retry must re-join the tracked straggler");
}
