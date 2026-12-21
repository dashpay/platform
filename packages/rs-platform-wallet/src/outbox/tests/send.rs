//! Sending a recorded operation: what is on disk before the first dispatch,
//! and what a send that failed leaves behind.

use std::sync::Arc;

use dpp::serialization::PlatformSerializable;

use super::{attempt, gate, probe, stored, transition, ScriptedStore, OTHER_WALLET, WALLET};
use crate::broadcast_outcome::test_sdks::{sdk_refusing_connections, sdk_without_addresses};
use crate::outbox::kind::Attribution;
use crate::outbox::record::{DispatchState, IntentKey, OperationState};
use crate::outbox::store::{InMemoryOutboxStore, OutboxStore};
use crate::outbox::{decodes_back, Outbox, Reservation, ReserveError, SendError, SentDelivery};
use crate::test_support::persisters::RecordingPersister;
use crate::test_support::test_platform_wallet_manager_with;
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;
use crate::PlatformWalletManager;

/// An engine over a store the test can read and fail.
fn engine() -> (Outbox, Arc<ScriptedStore>) {
    let store = ScriptedStore::over(Arc::new(InMemoryOutboxStore::new()));
    (Outbox::new(store.clone()), store)
}

/// A wallet registered with a manager, for the engine to send for.
struct Registered {
    manager: Arc<PlatformWalletManager<RecordingPersister>>,
    wallet: Arc<PlatformWallet>,
}

async fn registered() -> Registered {
    let (manager, wallet_id) =
        test_platform_wallet_manager_with(Arc::new(RecordingPersister::new())).await;
    let wallet = manager.get_wallet(&wallet_id).await.expect("the wallet");
    Registered { manager, wallet }
}

fn reserve(outbox: &Outbox, wallet_id: WalletId) -> Result<Reservation, ReserveError> {
    outbox.reserve(
        wallet_id,
        probe(Attribution::Unknown),
        IntentKey::new("intent"),
        vec![gate(1)],
    )
}

/// Whether nothing of the operation is left: no record, and its intent key
/// and gate free for the next one.
fn nothing_is_left(outbox: &Outbox, store: &ScriptedStore, wallet_id: WalletId) -> bool {
    store.open_operations(wallet_id).expect("open").is_empty() && reserve(outbox, wallet_id).is_ok()
}

#[tokio::test]
async fn should_send_nothing_when_the_attempt_cannot_be_stored() {
    let (outbox, store) = engine();
    let Registered {
        manager: _manager,
        wallet,
    } = registered().await;
    let wallet_id = wallet.wallet_id();
    let (sdk, _port) = sdk_refusing_connections();
    let reservation = reserve(&outbox, wallet_id).expect("reserve");
    store.fail("record_attempt");

    let sent = outbox
        .send_recorded(
            &sdk,
            &wallet,
            reservation,
            &transition(),
            None,
            sdk.version(),
        )
        .await;

    assert!(matches!(sent, Err(SendError::Store(_))), "{sent:?}");
    assert!(!store.calls().contains(&"claim_dispatch"));
    assert!(nothing_is_left(&outbox, &store, wallet_id));
}

#[tokio::test]
async fn should_withdraw_the_operation_when_no_dispatch_was_sent() {
    let (outbox, store) = engine();
    let Registered {
        manager: _manager,
        wallet,
    } = registered().await;
    let wallet_id = wallet.wallet_id();
    let sdk = sdk_without_addresses();
    let reservation = reserve(&outbox, wallet_id).expect("reserve");

    let sent = outbox
        .send_recorded(
            &sdk,
            &wallet,
            reservation,
            &transition(),
            None,
            sdk.version(),
        )
        .await;

    assert!(matches!(sent, Err(SendError::NeverSent(_))), "{sent:?}");
    assert!(nothing_is_left(&outbox, &store, wallet_id));
}

#[tokio::test]
async fn should_keep_the_operation_dispatched_when_a_dispatch_may_have_been_delivered() {
    let (outbox, store) = engine();
    let Registered {
        manager: _manager,
        wallet,
    } = registered().await;
    let wallet_id = wallet.wallet_id();
    let (sdk, _port) = sdk_refusing_connections();
    let reservation = reserve(&outbox, wallet_id).expect("reserve");

    let sent = outbox
        .send_recorded(
            &sdk,
            &wallet,
            reservation,
            &transition(),
            None,
            sdk.version(),
        )
        .await
        .expect("sent");

    assert!(matches!(sent.delivery, SentDelivery::MaybeDelivered(_)));
    assert_eq!(sent.hash, attempt().hash);
    let record = stored(&*store, sent.id);
    assert_eq!(record.state, OperationState::Dispatched);
    assert_eq!(record.attempts.len(), 1);
    assert_eq!(record.attempts[0].dispatch, DispatchState::MaybeSent);
    // Byte for byte what was broadcast, under the id the network knows it by.
    assert_eq!(
        record.attempts[0].bytes,
        transition().serialize_to_bytes().expect("serialize")
    );
    assert_eq!(record.attempts[0].hash, sent.hash);
    // And in the way of the same operation, and of a spend from its address.
    assert!(matches!(
        reserve(&outbox, wallet_id),
        Err(ReserveError::InProgress { by }) if by == sent.id
    ));
    assert!(matches!(
        outbox.ensure_gates_free(wallet_id, &[gate(2), gate(1)]),
        Err(ReserveError::GateHeld { gate: held, by }) if held == gate(1) && by == sent.id
    ));
    assert!(outbox.ensure_gates_free(wallet_id, &[gate(2)]).is_ok());
}

#[tokio::test]
async fn should_claim_the_dispatch_durably_before_the_first_dispatch() {
    let (outbox, store) = engine();
    let Registered {
        manager: _manager,
        wallet,
    } = registered().await;
    let wallet_id = wallet.wallet_id();
    let (sdk, _port) = sdk_refusing_connections();
    let reservation = reserve(&outbox, wallet_id).expect("reserve");

    outbox
        .send_recorded(
            &sdk,
            &wallet,
            reservation,
            &transition(),
            None,
            sdk.version(),
        )
        .await
        .expect("sent");

    // The bytes, then the claim, once, however many dispatches followed.
    assert_eq!(
        store.calls(),
        vec![
            "insert",
            "record_attempt",
            "claim_dispatch",
            "note_delivery"
        ]
    );
}

#[tokio::test]
async fn should_stop_before_dispatching_when_the_claim_fails_with_nothing_sent() {
    let (outbox, store) = engine();
    let Registered {
        manager: _manager,
        wallet,
    } = registered().await;
    let wallet_id = wallet.wallet_id();
    let (sdk, _port) = sdk_refusing_connections();
    let reservation = reserve(&outbox, wallet_id).expect("reserve");
    store.fail("claim_dispatch");

    let sent = outbox
        .send_recorded(
            &sdk,
            &wallet,
            reservation,
            &transition(),
            None,
            sdk.version(),
        )
        .await;

    // Refused at the first dispatch, so nothing was sent: a store failure
    // after a dispatch is `StoreAfterDispatch`.
    assert!(matches!(sent, Err(SendError::Store(_))), "{sent:?}");
    assert!(!store.calls().contains(&"note_delivery"));
    assert!(nothing_is_left(&outbox, &store, wallet_id));
}

#[tokio::test]
async fn should_say_the_record_stays_when_an_unsent_operation_cannot_be_withdrawn() {
    let (outbox, store) = engine();
    let Registered {
        manager: _manager,
        wallet,
    } = registered().await;
    let wallet_id = wallet.wallet_id();
    let sdk = sdk_without_addresses();
    let reservation = reserve(&outbox, wallet_id).expect("reserve");
    let id = reservation.id();
    store.fail("withdraw");

    let sent = outbox
        .send_recorded(
            &sdk,
            &wallet,
            reservation,
            &transition(),
            None,
            sdk.version(),
        )
        .await;

    // Marked dispatched and still stored: a later rebroadcast would send it,
    // so the caller must not be told it never will be.
    assert!(
        matches!(sent, Err(SendError::NotWithdrawn { .. })),
        "{sent:?}"
    );
    assert_eq!(stored(&*store, id).state, OperationState::Dispatched);
}

#[tokio::test]
async fn should_send_nothing_for_a_wallet_whose_records_were_purged() {
    let (outbox, store) = engine();
    let Registered {
        manager: _manager,
        wallet,
    } = registered().await;
    let wallet_id = wallet.wallet_id();
    let (sdk, _port) = sdk_refusing_connections();
    let reservation = reserve(&outbox, wallet_id).expect("reserve");
    outbox.purge_wallet(wallet_id).expect("purge");

    let sent = outbox
        .send_recorded(
            &sdk,
            &wallet,
            reservation,
            &transition(),
            None,
            sdk.version(),
        )
        .await;

    assert!(matches!(sent, Err(SendError::WalletRemoved)), "{sent:?}");
    assert!(!store.calls().contains(&"claim_dispatch"));
}

#[test]
fn should_withdraw_a_reservation_dropped_before_it_was_sent() {
    let (outbox, store) = engine();
    let reservation = reserve(&outbox, WALLET).expect("reserve");
    assert!(matches!(
        reserve(&outbox, WALLET),
        Err(ReserveError::InProgress { by }) if by == reservation.id()
    ));

    // A signature that failed, a caller that was cancelled.
    drop(reservation);

    assert!(nothing_is_left(&outbox, &store, WALLET));
}

#[test]
fn should_refuse_bytes_that_do_not_decode_back_to_the_same_transition() {
    let bytes = transition().serialize_to_bytes().expect("serialize");
    assert!(decodes_back(&bytes));

    let mut trailing = bytes.clone();
    trailing.push(0);
    assert!(!decodes_back(&trailing));
    assert!(!decodes_back(&bytes[..bytes.len() - 1]));
    assert!(!decodes_back(&[]));
}

#[tokio::test]
async fn should_keep_the_operation_dispatched_when_the_send_is_cancelled_mid_dispatch() {
    let (outbox, store) = engine();
    let Registered {
        manager: _manager,
        wallet,
    } = registered().await;
    let wallet_id = wallet.wallet_id();
    let (sdk, _port) = sdk_refusing_connections();
    let reservation = reserve(&outbox, wallet_id).expect("reserve");
    let id = reservation.id();
    {
        let state_transition = transition();
        let send = outbox.send_recorded(
            &sdk,
            &wallet,
            reservation,
            &state_transition,
            None,
            sdk.version(),
        );
        tokio::pin!(send);
        loop {
            assert!(
                futures::poll!(send.as_mut()).is_pending(),
                "the send ended before it could be cancelled"
            );
            if store.calls().contains(&"claim_dispatch") {
                break;
            }
            tokio::task::yield_now().await;
        }
        // Dropped here, with a dispatch in flight.
    }

    // The bytes may be on the network: the record and what it holds stay.
    assert_eq!(stored(&*store, id).state, OperationState::Dispatched);
    assert!(!store.calls().contains(&"withdraw"));
    assert!(matches!(
        reserve(&outbox, wallet_id),
        Err(ReserveError::InProgress { by }) if by == id
    ));
}

#[test]
fn should_take_a_gate_named_twice_once() {
    let (outbox, store) = engine();

    let reservation = outbox
        .reserve(
            WALLET,
            probe(Attribution::Unknown),
            IntentKey::new("intent"),
            vec![gate(2), gate(1), gate(2)],
        )
        .expect("reserve");

    assert_eq!(
        stored(&*store, reservation.id()).gates,
        vec![gate(1), gate(2)]
    );
}

#[tokio::test]
async fn should_send_nothing_for_an_operation_reserved_after_the_wallet_was_removed() {
    let (outbox, store) = engine();
    let Registered { manager, wallet } = registered().await;
    let wallet_id = wallet.wallet_id();
    let (sdk, _port) = sdk_refusing_connections();
    outbox.purge_wallet(wallet_id).expect("purge");
    manager.remove_wallet(&wallet_id).await.expect("remove");

    // Through the handle taken before the removal, and after its purge, so
    // the record is there to be found.
    let reservation = reserve(&outbox, wallet_id).expect("reserve");
    let sent = outbox
        .send_recorded(
            &sdk,
            &wallet,
            reservation,
            &transition(),
            None,
            sdk.version(),
        )
        .await;

    assert!(matches!(sent, Err(SendError::WalletRemoved)), "{sent:?}");
    assert!(!store.calls().contains(&"record_attempt"));
    assert!(!store.calls().contains(&"claim_dispatch"));
    // Nor is anything in the way of a wallet re-created under the id.
    assert!(nothing_is_left(&outbox, &store, wallet_id));
}

#[tokio::test]
async fn should_write_and_send_nothing_while_the_wallet_is_being_removed() {
    let (outbox, store) = engine();
    let Registered {
        manager: _manager,
        wallet,
    } = registered().await;
    let (sdk, _port) = sdk_refusing_connections();
    let reservation = reserve(&outbox, wallet.wallet_id()).expect("reserve");
    let state_transition = transition();
    // What a removal holds from before its purge until it is done.
    let teardown = wallet.generation().teardown_guard().await;

    let send = outbox.send_recorded(
        &sdk,
        &wallet,
        reservation,
        &state_transition,
        None,
        sdk.version(),
    );
    tokio::pin!(send);
    for _ in 0..8 {
        assert!(futures::poll!(send.as_mut()).is_pending());
        tokio::task::yield_now().await;
    }
    assert_eq!(store.calls(), vec!["insert"]);

    drop(teardown);
    send.await.expect("the wallet was not removed after all");
    assert!(store.calls().contains(&"claim_dispatch"));
}

#[tokio::test]
async fn should_send_nothing_for_an_operation_of_another_wallet() {
    let (outbox, store) = engine();
    let Registered {
        manager: _manager,
        wallet,
    } = registered().await;
    let (sdk, _port) = sdk_refusing_connections();
    let reservation = reserve(&outbox, OTHER_WALLET).expect("reserve");

    let sent = outbox
        .send_recorded(
            &sdk,
            &wallet,
            reservation,
            &transition(),
            None,
            sdk.version(),
        )
        .await;

    assert!(matches!(sent, Err(SendError::OtherWallet)), "{sent:?}");
    assert!(nothing_is_left(&outbox, &store, OTHER_WALLET));
}

/// A reservation dropped while the store fails leaves its record behind,
/// holding the request and its gate. The engine withdraws it before the
/// next reservation, once the store works again.
#[test]
fn should_withdraw_a_reservation_the_store_failed_to_withdraw_before_the_next_one() {
    let (outbox, store) = engine();
    let abandoned_by_its_signer = reserve(&outbox, WALLET).expect("reserved");
    let left = abandoned_by_its_signer.id();
    store.fail("withdraw");
    drop(abandoned_by_its_signer);
    assert!(store.get(left).expect("get").is_some());

    // Still failing: it stays in the way, and is kept for the next try.
    assert!(matches!(
        reserve(&outbox, WALLET),
        Err(ReserveError::InProgress { by }) if by == left
    ));
    store.heal();
    // What a request does before it reserves: it lists the open operations
    // to settle the earlier ones, and must not meet this one.
    assert!(outbox.open_operations(WALLET).expect("listed").is_empty());
    outbox
        .ensure_gates_free(WALLET, &[gate(1)])
        .expect("the gate is free");
    let next = reserve(&outbox, WALLET).expect("reserved once the store works");

    assert_ne!(next.id(), left);
    assert_eq!(store.get(left).expect("get"), None);
}
