//! A fork reaches the store as a write of its own, between the rounds around it.

use super::sent_payment_verdict_tests::{
    owner, sent_transaction, stored_status, wallet_with_payment,
};
use super::*;
use crate::changeset::PersistenceErrorKind;
use crate::test_support::{RecordedWrite, RecordingPersister};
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

/// What the adapter did with `events`, all queued before it wakes: whether it latched a fault.
async fn adapt<P: RoundStore + Send + Sync + 'static>(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    store: &Arc<P>,
    durable_cursors: &DurableCursors,
    events: Vec<WalletEvent>,
) -> bool {
    let (sender, receiver) = mpsc::unbounded_channel();
    for event in events {
        sender.send(event).unwrap();
    }
    drop(sender);
    let fault = Arc::new(AtomicBool::new(false));
    spawn_wallet_event_adapter_with_durable_cursors(
        Arc::clone(wallet_manager),
        Arc::downgrade(store),
        receiver,
        Arc::clone(&fault),
        Arc::clone(durable_cursors),
        CancellationToken::new(),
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

#[tokio::test]
async fn should_store_a_refused_fork_before_anything_later() {
    let (wallet_manager, wallet_id, _) =
        wallet_with_payment(PaymentDirection::Sent, PaymentStatus::Pending).await;
    let store = Arc::new(RecordingPersister::new().following_forks(Vec::new()));
    let queue = Arc::new(CommitQueue::new(
        Arc::clone(&store) as Arc<dyn PlatformWalletPersistence>
    ));
    queue.register(wallet_id);
    store.fail_next_store(PersistenceErrorKind::Transient);

    let faulted = adapt(
        &wallet_manager,
        &queue,
        &DurableCursors::default(),
        vec![fork(wallet_id, Vec::new()), block(wallet_id, FORK + 1)],
    )
    .await;

    assert!(faulted, "a refused fork holds the sync height back");
    assert_eq!(order(&store), ["fork 100", "101"]);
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

/// The payment's status in memory after a fork, and in the round stored after it.
async fn payment_after_a_fork(
    before: PaymentStatus,
    store: RecordingPersister,
    named: Vec<Txid>,
) -> (PaymentStatus, Option<PaymentStatus>) {
    let (wallet_manager, wallet_id, txid) =
        wallet_with_payment(PaymentDirection::Sent, before).await;
    let store = Arc::new(store.attesting(PersistenceCapabilities::DASHPAY_PAYMENTS));

    adapt(
        &wallet_manager,
        &store,
        &DurableCursors::default(),
        vec![fork(wallet_id, named)],
    )
    .await;

    let stored = store.writes().into_iter().find_map(|write| match write {
        RecordedWrite::Changes(round) => round.dashpay_payments_overlay,
        RecordedWrite::Truncation(_) => None,
    });
    (
        stored_status(&wallet_manager, &wallet_id, &txid).await,
        stored.map(|overlay| overlay[&owner()][&txid].status),
    )
}

#[tokio::test]
async fn should_return_a_payment_to_pending_when_a_fork_drops_its_block() {
    let payment = sent_transaction().txid();
    let follower = |removed| RecordingPersister::new().following_forks(removed);

    for (named, removed) in [
        (vec![payment], vec![]),
        // After a restart only the store knows what was in the replaced blocks.
        (vec![], vec![payment]),
    ] {
        assert_eq!(
            payment_after_a_fork(PaymentStatus::Confirmed, follower(removed), named).await,
            (PaymentStatus::Pending, Some(PaymentStatus::Pending))
        );
    }
    assert_eq!(
        payment_after_a_fork(PaymentStatus::Failed, follower(vec![]), vec![payment]).await,
        (PaymentStatus::Failed, None)
    );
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
            (PaymentStatus::Confirmed, None)
        );
    }
}
