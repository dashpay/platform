//! A fork reaches the store as a write of its own, between the rounds around it.

use super::sent_payment_verdict_tests::{
    chainlocked_reinstatement, owner, sent_transaction, stored_status, wallet_with_payment,
};
use super::*;
use crate::changeset::PersistenceErrorKind;
use crate::test_support::{GatedPersister, RecordedWrite, RecordingPersister};
use crate::wallet::identity::PaymentDirection;
use key_wallet::WalletCoreBalance;

const FORK: u32 = 100;

fn block(wallet_id: WalletId, height: u32) -> WalletEvent {
    WalletEvent::BlockProcessed {
        wallet_id,
        height,
        chain_lock: None,
        inserted: Vec::new(),
        updated: Vec::new(),
        matured: Vec::new(),
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
        addresses_derived: Vec::new(),
        locked_outpoints: Vec::new(),
    }
}

fn fork(wallet_id: WalletId, txids: Vec<Txid>) -> WalletEvent {
    WalletEvent::ChainTruncated {
        wallet_id,
        height: FORK,
        txids,
        unconfirmed_txids: Vec::new(),
        restored_outpoints: Vec::new(),
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
    }
}

/// Start the adapter with `events` queued, and no more to come.
fn start<P: RoundStore + Send + Sync + 'static>(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    store: &Arc<P>,
    durable_cursors: &DurableCursors,
    events: Vec<WalletEvent>,
    fault: &Arc<AtomicBool>,
    cancel: &CancellationToken,
) -> JoinHandle<()> {
    let (sender, receiver) = mpsc::unbounded_channel();
    for event in events {
        sender.send(event).unwrap();
    }
    spawn_wallet_event_adapter_with_durable_cursors(
        Arc::clone(wallet_manager),
        Arc::downgrade(store),
        receiver,
        Arc::clone(fault),
        Arc::clone(durable_cursors),
        cancel.clone(),
    )
}

/// What the adapter did with `events`, all queued before it wakes: whether it latched a fault.
async fn adapt<P: RoundStore + Send + Sync + 'static>(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    store: &Arc<P>,
    durable_cursors: &DurableCursors,
    events: Vec<WalletEvent>,
) -> bool {
    let fault = Arc::new(AtomicBool::new(false));
    let cancel = CancellationToken::new();
    start(
        wallet_manager,
        store,
        durable_cursors,
        events,
        &fault,
        &cancel,
    )
    .await
    .unwrap();
    fault.load(Ordering::Relaxed)
}

/// The processed height of each round that carried one, and `fork` for each truncation.
fn order(store: &RecordingPersister) -> Vec<String> {
    store
        .writes()
        .into_iter()
        .filter_map(|write| match write {
            RecordedWrite::Changes(round) => round
                .core?
                .last_processed_height
                .map(|height| height.to_string()),
            RecordedWrite::Truncation(truncation) => Some(format!("fork {}", truncation.height)),
        })
        .collect()
}

#[tokio::test]
async fn should_store_a_fork_between_what_came_before_it_and_after() {
    let (wallet_manager, wallet_id, _) =
        wallet_with_payment(PaymentDirection::Sent, PaymentStatus::Pending).await;
    let store = Arc::new(RecordingPersister::new().following_forks(Vec::new()));
    let cursors = DurableCursors::default();
    cursors
        .lock()
        .await
        .insert(wallet_id, DurableCursor::at(FORK + 2));

    let faulted = adapt(
        &wallet_manager,
        &store,
        &cursors,
        vec![
            block(wallet_id, FORK + 1),
            block(wallet_id, FORK + 2),
            fork(wallet_id, Vec::new()),
            fork(wallet_id, Vec::new()),
            block(wallet_id, FORK + 1),
        ],
    )
    .await;

    assert!(!faulted);
    assert_eq!(order(&store), ["102", "fork 100", "fork 100", "101"]);
    assert_eq!(
        cursors.lock().await.get(&wallet_id),
        Some(&DurableCursor::at(FORK)),
        "the recorded cursor comes down with the stored one"
    );
}

#[tokio::test(start_paused = true)]
async fn should_store_a_refused_fork_before_anything_later() {
    let (wallet_manager, wallet_id, _) =
        wallet_with_payment(PaymentDirection::Sent, PaymentStatus::Pending).await;
    let store = Arc::new(RecordingPersister::new().following_forks(Vec::new()));
    let queue = Arc::new(CommitQueue::new(
        Arc::clone(&store) as Arc<dyn PlatformWalletPersistence>
    ));
    queue.register(wallet_id);
    store.fail_next_store(PersistenceErrorKind::Transient);
    let cursors = DurableCursors::default();
    cursors
        .lock()
        .await
        .insert(wallet_id, DurableCursor::at(FORK + 2));

    let faulted = adapt(
        &wallet_manager,
        &queue,
        &cursors,
        vec![fork(wallet_id, Vec::new()), block(wallet_id, FORK + 1)],
    )
    .await;

    assert!(faulted, "a refused fork holds the sync height back");
    assert_eq!(order(&store), ["fork 100", "101"]);
    assert_eq!(
        cursors.lock().await.get(&wallet_id),
        Some(&DurableCursor::at(FORK))
    );
}

#[tokio::test]
async fn should_not_offer_a_fork_to_a_store_that_cannot_follow_one() {
    let (wallet_manager, wallet_id, _) =
        wallet_with_payment(PaymentDirection::Sent, PaymentStatus::Pending).await;
    let store = Arc::new(RecordingPersister::new());

    let faulted = adapt(
        &wallet_manager,
        &store,
        &DurableCursors::default(),
        vec![fork(wallet_id, Vec::new()), block(wallet_id, FORK + 1)],
    )
    .await;

    assert!(!faulted, "nothing was refused");
    assert_eq!(order(&store), ["101"]);
}

/// The payment's status in memory once the adapter has handled a fork.
async fn payment_after_a_fork(
    before: PaymentStatus,
    store: RecordingPersister,
    named: Vec<Txid>,
) -> PaymentStatus {
    let (wallet_manager, wallet_id, txid) =
        wallet_with_payment(PaymentDirection::Sent, before).await;
    adapt(
        &wallet_manager,
        &Arc::new(store),
        &DurableCursors::default(),
        vec![fork(wallet_id, named)],
    )
    .await;
    stored_status(&wallet_manager, &wallet_id, &txid).await
}

#[tokio::test]
async fn should_return_a_payment_to_pending_when_a_fork_drops_its_block() {
    let payment = sent_transaction().txid();
    let follower = |removed| RecordingPersister::new().following_forks(removed);

    // After a restart only the store knows what was in the replaced blocks.
    for named in [vec![payment], vec![]] {
        for (before, after) in [
            (PaymentStatus::Confirmed, PaymentStatus::Pending),
            (PaymentStatus::Failed, PaymentStatus::Failed),
        ] {
            assert_eq!(
                payment_after_a_fork(before, follower(vec![payment]), named.clone()).await,
                after
            );
        }
    }
}

/// Another writer of the wallet makes the store take the refused fork. Until it does, the payment
/// keeps its confirmation and no later event is looked at.
#[tokio::test(start_paused = true)]
async fn should_look_at_nothing_later_until_the_store_takes_a_refused_fork() {
    let payment = sent_transaction().txid();
    let (wallet_manager, wallet_id, txid) =
        wallet_with_payment(PaymentDirection::Sent, PaymentStatus::Confirmed).await;
    let store = Arc::new(RecordingPersister::new().following_forks(vec![payment]));
    let queue = Arc::new(CommitQueue::new(
        Arc::clone(&store) as Arc<dyn PlatformWalletPersistence>
    ));
    let commits = queue.register(wallet_id);
    let cursors = DurableCursors::default();
    store.refuse_stores(Some(PersistenceErrorKind::Transient));
    let adapter = start(
        &wallet_manager,
        &queue,
        &cursors,
        vec![fork(wallet_id, vec![]), block(wallet_id, FORK + 1)],
        &Arc::default(),
        &CancellationToken::new(),
    );

    tokio::time::sleep(REFUSED_FORK_RETRY_INTERVAL * 5 / 2).await;
    assert!(order(&store).is_empty());
    assert_eq!(
        stored_status(&wallet_manager, &wallet_id, &txid).await,
        PaymentStatus::Confirmed
    );
    store.refuse_stores(None);
    commits.settle().unwrap();
    assert_eq!(order(&store), ["fork 100"]);
    adapter.await.unwrap();
    assert_eq!(order(&store), ["fork 100", "101"]);
    assert_eq!(
        stored_status(&wallet_manager, &wallet_id, &txid).await,
        PaymentStatus::Pending
    );
    assert!(commits.unmined().is_empty());
}

/// A busy database holds an offer for seconds, and registering any wallet needs the cursors.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn should_leave_the_cursors_free_while_the_store_is_offered_a_fork_again() {
    let (wallet_manager, wallet_id, _) =
        wallet_with_payment(PaymentDirection::Sent, PaymentStatus::Pending).await;
    let store = Arc::new(GatedPersister::new(
        RecordingPersister::new().following_forks(Vec::new()),
    ));
    let gate = store.gate();
    let queue = Arc::new(CommitQueue::new(
        Arc::clone(&store) as Arc<dyn PlatformWalletPersistence>
    ));
    queue.register(wallet_id);
    store
        .inner()
        .fail_next_store(PersistenceErrorKind::Transient);
    let cursors = DurableCursors::default();
    let fault = Arc::new(AtomicBool::new(false));
    let adapter = start(
        &wallet_manager,
        &queue,
        &cursors,
        vec![fork(wallet_id, Vec::new())],
        &fault,
        &CancellationToken::new(),
    );
    while !fault.load(Ordering::Relaxed) {
        tokio::task::yield_now().await;
    }
    gate.close();
    let held = gate.clone();
    tokio::task::spawn_blocking(move || held.wait_for_held(1))
        .await
        .unwrap();

    let free = cursors.cursors.try_lock().is_ok();
    gate.open();
    adapter.await.unwrap();
    assert!(free);
    assert_eq!(order(store.inner()), ["fork 100"]);
}

/// The wallet is removed while the store refuses its fork, and maybe registered again. The adapter
/// offers the fork on, and looks at nothing of the next registration before the store took it.
#[tokio::test(start_paused = true)]
async fn should_store_the_refused_fork_of_a_removed_wallet_before_anything_of_the_next() {
    for registered_again in [false, true] {
        let (wallet_manager, wallet_id, _) =
            wallet_with_payment(PaymentDirection::Sent, PaymentStatus::Pending).await;
        let store = Arc::new(RecordingPersister::new().following_forks(Vec::new()));
        let queue = Arc::new(CommitQueue::new(
            Arc::clone(&store) as Arc<dyn PlatformWalletPersistence>
        ));
        queue.register(wallet_id);
        store.refuse_stores(Some(PersistenceErrorKind::Transient));
        let adapter = start(
            &wallet_manager,
            &queue,
            &DurableCursors::default(),
            vec![fork(wallet_id, Vec::new()), block(wallet_id, FORK + 1)],
            &Arc::default(),
            &CancellationToken::new(),
        );
        tokio::time::sleep(REFUSED_FORK_RETRY_INTERVAL * 5 / 2).await;

        queue.retire(&wallet_id);
        if registered_again {
            queue.register(wallet_id);
        }
        tokio::time::sleep(REFUSED_FORK_RETRY_INTERVAL * 2).await;
        store.refuse_stores(None);
        adapter.await.unwrap();

        let expected: &[&str] = if registered_again {
            &["fork 100", "101"]
        } else {
            &["fork 100"]
        };
        assert_eq!(order(&store), expected);
    }
}

/// The wallet is removed before the adapter comes to its fork.
#[tokio::test]
async fn should_store_a_fork_that_was_queued_when_its_wallet_was_removed() {
    let (wallet_manager, wallet_id, _) =
        wallet_with_payment(PaymentDirection::Sent, PaymentStatus::Pending).await;
    let store = Arc::new(RecordingPersister::new().following_forks(Vec::new()));
    let queue = Arc::new(CommitQueue::new(
        Arc::clone(&store) as Arc<dyn PlatformWalletPersistence>
    ));
    let cursors = DurableCursors::default();
    wallet_manager
        .write()
        .await
        .remove_wallet(&wallet_id)
        .unwrap();
    cursors.retired().insert(
        wallet_id,
        RetiredBarrier {
            forks_in_flight: 2,
            ..Default::default()
        },
    );

    adapt(
        &wallet_manager,
        &queue,
        &cursors,
        vec![fork(wallet_id, Vec::new()), block(wallet_id, FORK + 1)],
    )
    .await;

    assert_eq!(order(&store), ["fork 100"]);
    assert_eq!(cursors.retired()[&wallet_id].forks_in_flight, 1);
}

/// A shutdown does not wait for the store. What is still queued is owed behind the fork, for the
/// last settlement. A payment mined again meanwhile is pending in the store, next to the record of
/// its new block: the first sweep after the next load confirms it.
#[tokio::test(start_paused = true)]
async fn should_stop_waiting_for_the_store_at_shutdown() {
    let payment = sent_transaction().txid();
    let (wallet_manager, wallet_id, txid) =
        wallet_with_payment(PaymentDirection::Sent, PaymentStatus::Confirmed).await;
    let store = Arc::new(
        RecordingPersister::new()
            .following_forks(vec![payment])
            .attesting(PersistenceCapabilities::DASHPAY_PAYMENTS),
    );
    let queue = Arc::new(CommitQueue::new(
        Arc::clone(&store) as Arc<dyn PlatformWalletPersistence>
    ));
    let commits = queue.register(wallet_id);
    store.refuse_stores(Some(PersistenceErrorKind::Transient));
    let cancel = CancellationToken::new();
    let adapter = start(
        &wallet_manager,
        &queue,
        &DurableCursors::default(),
        vec![
            fork(wallet_id, vec![payment]),
            chainlocked_reinstatement(wallet_id),
            block(wallet_id, 1_499_061),
        ],
        &Arc::default(),
        &cancel,
    );
    tokio::time::sleep(REFUSED_FORK_RETRY_INTERVAL * 5 / 2).await;

    cancel.cancel();
    adapter.await.unwrap();

    store.refuse_stores(None);
    commits.settle().unwrap();
    assert_eq!(order(&store), ["fork 100", "1499061"]);
    assert_eq!(
        reopened_status(&store, &[payment], &txid),
        PaymentStatus::Pending
    );
    let mined_again = store.writes().into_iter().any(|write| match write {
        RecordedWrite::Changes(round) => round.core.is_some_and(|core| {
            core.records
                .iter()
                .any(|record| record.txid == payment && record.is_confirmed())
        }),
        RecordedWrite::Truncation(_) => false,
    });
    assert!(mined_again, "the record behind the fork has the new block");
}

/// The store has recovered since the last offer. It gets one more, before the adapter looks at what
/// is left: a payment mined again keeps its new confirmation, and the fork of a removed wallet, which
/// the last settlement does not cover, is stored.
#[tokio::test(start_paused = true)]
async fn should_offer_a_refused_fork_once_more_at_shutdown() {
    let payment = sent_transaction().txid();
    for removed in [false, true] {
        let (wallet_manager, wallet_id, txid) =
            wallet_with_payment(PaymentDirection::Sent, PaymentStatus::Confirmed).await;
        let store = Arc::new(
            RecordingPersister::new()
                .following_forks(vec![payment])
                .attesting(PersistenceCapabilities::DASHPAY_PAYMENTS),
        );
        let queue = Arc::new(CommitQueue::new(
            Arc::clone(&store) as Arc<dyn PlatformWalletPersistence>
        ));
        queue.register(wallet_id);
        store.refuse_stores(Some(PersistenceErrorKind::Transient));
        let cancel = CancellationToken::new();
        let adapter = start(
            &wallet_manager,
            &queue,
            &DurableCursors::default(),
            vec![
                fork(wallet_id, vec![payment]),
                chainlocked_reinstatement(wallet_id),
            ],
            &Arc::default(),
            &cancel,
        );
        tokio::time::sleep(REFUSED_FORK_RETRY_INTERVAL * 5 / 2).await;
        if removed {
            queue.retire(&wallet_id);
        }
        store.refuse_stores(None);

        cancel.cancel();
        adapter.await.unwrap();

        if removed {
            assert_eq!(order(&store), ["fork 100"]);
        } else {
            assert_eq!(order(&store), ["fork 100", "1499060"]);
            assert_eq!(
                reopened_status(&store, &[payment], &txid),
                PaymentStatus::Confirmed
            );
        }
    }
}

/// The store still holds the payment's block, and the next pass over its records would confirm the
/// payment again.
#[tokio::test]
async fn should_leave_a_payment_confirmed_when_the_store_keeps_its_block() {
    let named = vec![sent_transaction().txid()];
    let refusing = RecordingPersister::new().following_forks(Vec::new());
    refusing.fail_next_store(PersistenceErrorKind::Fatal);

    for store in [RecordingPersister::new(), refusing] {
        assert_eq!(
            payment_after_a_fork(PaymentStatus::Confirmed, store, named.clone()).await,
            PaymentStatus::Confirmed
        );
    }
}

/// The status a reopened store would give the payment `txid`, confirmed before the first write.
fn reopened_status(store: &RecordingPersister, removed: &[Txid], txid: &str) -> PaymentStatus {
    let mut status = PaymentStatus::Confirmed;
    for write in store.writes() {
        match write {
            RecordedWrite::Truncation(_) => {
                if removed.iter().any(|removed| removed.to_string() == txid) {
                    status = PaymentStatus::Pending;
                }
            }
            RecordedWrite::Changes(round) => {
                let overlay = round.dashpay_payments_overlay.unwrap_or_default();
                if let Some(payment) = overlay.get(&owner()).and_then(|rows| rows.get(txid)) {
                    status = payment.status;
                }
            }
        }
    }
    status
}

/// The new branch mines the payment again while the store still refuses the fork, however often it
/// does. The fork takes the old confirmation first, then the block gives the new one, in the wallet
/// and in the store.
#[tokio::test(start_paused = true)]
async fn should_keep_a_payment_confirmed_that_is_mined_again_while_the_store_refuses_the_fork() {
    let payment = sent_transaction().txid();
    for refusals in 0..=6 {
        let (wallet_manager, wallet_id, txid) =
            wallet_with_payment(PaymentDirection::Sent, PaymentStatus::Confirmed).await;
        let store = Arc::new(
            RecordingPersister::new()
                .following_forks(vec![payment])
                .attesting(PersistenceCapabilities::DASHPAY_PAYMENTS),
        );
        let queue = Arc::new(CommitQueue::new(
            Arc::clone(&store) as Arc<dyn PlatformWalletPersistence>
        ));
        queue.register(wallet_id);
        store.answer_next_writes(vec![Some(PersistenceErrorKind::Transient); refusals]);

        adapt(
            &wallet_manager,
            &queue,
            &DurableCursors::default(),
            vec![
                fork(wallet_id, vec![payment]),
                chainlocked_reinstatement(wallet_id),
                block(wallet_id, 1_499_061),
            ],
        )
        .await;

        assert_eq!(
            (
                stored_status(&wallet_manager, &wallet_id, &txid).await,
                reopened_status(&store, &[payment], &txid),
            ),
            (PaymentStatus::Confirmed, PaymentStatus::Confirmed),
            "(live, reopened) after {refusals} refusals"
        );
    }
}
