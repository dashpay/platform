//! Sending a recorded operation: what is on disk before the first dispatch,
//! and what a send that failed leaves behind.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use dpp::serialization::PlatformSerializable;
use futures::FutureExt;

use super::{
    asset_lock_attempt, asset_lock_transition, attempt, dispatched_on_asset_lock, further_probe,
    gate, inserted, operation, out_point_gate, probe, stored, transition, ScriptedStore,
    OTHER_WALLET, WALLET,
};
use crate::broadcast_outcome::test_sdks::{sdk_refusing_connections, sdk_without_addresses};
use crate::outbox::crash_point::Stage;
use crate::outbox::kind::Attribution;
use crate::outbox::policy::ResumePolicy;
use crate::outbox::record::{
    Attempt, DispatchState, IntentKey, LandedBy, NewOperation, OperationId, OperationState,
};
use crate::outbox::resolve::Resolution;
use crate::outbox::store::{InMemoryOutboxStore, OutboxStore, OutboxStoreError};
use crate::outbox::{
    decodes_back, FurtherAttemptError, Outbox, Reservation, ReserveError, SendError, Sent,
    SentDelivery,
};
use crate::test_support::outbox::ScriptedReads;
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

/// A dispatched operation of the wallet that holds the asset lock outpoint
/// numbered 1 and takes further attempts, as its first send left it.
fn dispatched_asset_lock_operation(store: &ScriptedStore, wallet_id: WalletId) -> OperationId {
    dispatched_on_asset_lock(store, wallet_id, further_probe(Attribution::Unknown), 1)
}

/// Sign again over the outpoint numbered `n` and send it as a further
/// attempt of the operation.
async fn send_further(
    outbox: &Outbox,
    sdk: &dash_sdk::Sdk,
    wallet: &PlatformWallet,
    id: OperationId,
    n: u8,
) -> Result<Sent, FurtherAttemptError> {
    outbox
        .send_further_attempt(
            sdk,
            wallet,
            id,
            &asset_lock_transition(n, 1),
            None,
            || {},
            sdk.version(),
        )
        .await
}

#[tokio::test]
async fn should_store_a_further_attempt_before_it_is_sent_and_keep_the_earlier_one() {
    let (outbox, store) = engine();
    let Registered {
        manager: _manager,
        wallet,
    } = registered().await;
    let wallet_id = wallet.wallet_id();
    let (sdk, _port) = sdk_refusing_connections();
    let id = dispatched_asset_lock_operation(&store, wallet_id);
    let before = store.calls().len();

    let sent = send_further(&outbox, &sdk, &wallet, id, 1)
        .await
        .expect("sent");

    assert!(matches!(sent.delivery, SentDelivery::MaybeDelivered(_)));
    assert_eq!((sent.id, sent.hash), (id, asset_lock_attempt(1, 1).hash));
    // The bytes are kept, and marked as possibly sent, before the dispatch,
    // and nothing claims or withdraws the record a second time.
    assert_eq!(store.calls()[before..], ["record_attempt", "note_delivery"]);
    let record = stored(&*store, id);
    assert_eq!(record.state, OperationState::Dispatched);
    assert_eq!(
        record.attempts,
        vec![
            Attempt {
                dispatch: DispatchState::MaybeSent,
                ..asset_lock_attempt(1, 0)
            },
            Attempt {
                dispatch: DispatchState::MaybeSent,
                protocol_version: sdk.version().protocol_version,
                ..asset_lock_attempt(1, 1)
            },
        ]
    );
    // Byte for byte what was broadcast.
    assert_eq!(
        record.attempts[1].bytes,
        asset_lock_transition(1, 1)
            .serialize_to_bytes()
            .expect("serialize")
    );
    assert_eq!(
        store
            .gate_holder(wallet_id, &[out_point_gate(1)])
            .expect("holder"),
        Some((out_point_gate(1), id))
    );
}

/// What giving up writes for the operation comes after what the host is told of its first attempt.
#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_tell_the_host_of_the_first_attempt_in_one_step_with_its_claim() {
    let (outbox, store) = engine();
    let outbox = Arc::new(outbox);
    let Registered {
        manager: _manager,
        wallet,
    } = registered().await;
    let (sdk, _port) = sdk_refusing_connections();
    let mut reservation = reserve(&outbox, wallet.wallet_id()).expect("reserve");
    let told = Arc::new(AtomicBool::new(false));
    reservation.on_dispatch_claimed({
        let (outbox, told) = (Arc::clone(&outbox), Arc::clone(&told));
        move || {
            assert_eq!(store.calls().last(), Some(&"claim_dispatch"));
            assert!(outbox.changing.try_lock().is_err());
            told.store(true, Ordering::SeqCst);
        }
    });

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

    assert!(told.load(Ordering::SeqCst));
}

/// Where an operation tells the host of what the attempt changed: the record outlives a stop by
/// then, and nothing is sent yet.
#[tokio::test]
async fn should_run_the_hook_of_a_further_attempt_between_its_record_and_its_dispatch() {
    let (outbox, store) = engine();
    let Registered {
        manager: _manager,
        wallet,
    } = registered().await;
    let (sdk, _port) = sdk_refusing_connections();
    let id = dispatched_asset_lock_operation(&store, wallet.wallet_id());
    let before = store.calls().len();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let stages = Arc::clone(&seen);
    outbox.on_stage(move |stage| stages.lock().unwrap().push(format!("{stage:?}")));

    outbox
        .send_further_attempt(
            &sdk,
            &wallet,
            id,
            &asset_lock_transition(1, 1),
            None,
            || {
                assert_eq!(store.calls()[before..], ["record_attempt"]);
                assert!(
                    outbox.changing.try_lock().is_err(),
                    "one step with the record beside whoever closes the operation"
                );
                seen.lock().unwrap().push("the hook".to_string());
            },
            sdk.version(),
        )
        .await
        .expect("sent");

    assert_eq!(
        *seen.lock().unwrap(),
        ["BytesStored", "the hook", "DispatchClaimed", "Dispatched"]
    );
}

#[tokio::test]
async fn should_not_run_the_hook_of_a_further_attempt_that_is_refused() {
    let (outbox, store) = engine();
    let Registered {
        manager: _manager,
        wallet,
    } = registered().await;
    let (sdk, _port) = sdk_refusing_connections();
    let id = dispatched_asset_lock_operation(&store, wallet.wallet_id());

    // The attempt spends another outpoint than the operation holds, or the store does not keep it.
    for (n, failing) in [(2, None), (1, Some("record_attempt"))] {
        if let Some(call) = failing {
            store.fail(call);
        }
        let refused = outbox
            .send_further_attempt(
                &sdk,
                &wallet,
                id,
                &asset_lock_transition(n, 1),
                None,
                || panic!("the hook ran for a refused attempt"),
                sdk.version(),
            )
            .await;
        assert!(
            matches!(refused, Err(FurtherAttemptError::Store(_))),
            "{refused:?}"
        );
        store.heal();
    }
}

/// The attempt is recorded, so the resume loop sends it later: the host has to know of it.
#[tokio::test]
async fn should_run_the_hook_of_a_recorded_attempt_whose_dispatch_is_not_noted() {
    let (outbox, store) = engine();
    let Registered {
        manager: _manager,
        wallet,
    } = registered().await;
    let (sdk, _port) = sdk_refusing_connections();
    let id = dispatched_asset_lock_operation(&store, wallet.wallet_id());
    store.fail("note_delivery");
    let ran = AtomicBool::new(false);

    let refused = outbox
        .send_further_attempt(
            &sdk,
            &wallet,
            id,
            &asset_lock_transition(1, 1),
            None,
            || ran.store(true, Ordering::SeqCst),
            sdk.version(),
        )
        .await;

    assert!(
        matches!(refused, Err(FurtherAttemptError::Store(_))),
        "{refused:?}"
    );
    assert!(ran.load(Ordering::SeqCst));
    store.heal();
    let attempts = store.get(id).unwrap().expect("kept").attempts;
    assert_eq!(attempts.len(), 2);
    assert_eq!(attempts[1].dispatch, DispatchState::NotYet);
}

#[tokio::test]
async fn should_keep_the_record_dispatched_when_a_further_attempt_was_never_delivered() {
    let (outbox, store) = engine();
    let Registered {
        manager: _manager,
        wallet,
    } = registered().await;
    let wallet_id = wallet.wallet_id();
    let sdk = sdk_without_addresses();
    let id = dispatched_asset_lock_operation(&store, wallet_id);

    let sent = send_further(&outbox, &sdk, &wallet, id, 1).await;

    assert!(
        matches!(sent, Err(FurtherAttemptError::NeverDelivered(_))),
        "{sent:?}"
    );
    // The earlier attempt may have reached a node, so nothing is withdrawn:
    // the operation still holds its outpoint, and the attempt stays its
    // latest one, for the resume loop to send.
    assert!(!store.calls().contains(&"withdraw"));
    let record = stored(&*store, id);
    assert_eq!(record.state, OperationState::Dispatched);
    assert_eq!(record.attempts.len(), 2);
    assert_eq!(record.attempts[1].hash, asset_lock_attempt(1, 1).hash);
    assert_eq!(record.attempts[1].dispatch, DispatchState::NotYet);
    assert!(matches!(
        outbox.ensure_gates_free(wallet_id, &[out_point_gate(1)]),
        Err(ReserveError::GateHeld { by, .. }) if by == id
    ));
}

#[tokio::test]
async fn should_send_nothing_of_a_further_attempt_the_record_refuses() {
    let (outbox, store) = engine();
    let Registered {
        manager: _manager,
        wallet,
    } = registered().await;
    let wallet_id = wallet.wallet_id();
    let (sdk, _port) = sdk_refusing_connections();
    let refused = |sent: Result<Sent, FurtherAttemptError>| {
        matches!(
            sent,
            Err(FurtherAttemptError::Store(
                OutboxStoreError::NotAllowed { .. }
            ))
        )
    };

    // It spends another outpoint than the operation holds: it could execute
    // beside the earlier attempt.
    let id = dispatched_asset_lock_operation(&store, wallet_id);
    assert!(refused(send_further(&outbox, &sdk, &wallet, id, 2).await));
    // The operation is closed: its outcome is known.
    store
        .set_outcome(
            id,
            OperationState::Landed {
                height: 7,
                by: LandedBy::Hash,
            },
        )
        .expect("outcome");
    assert!(refused(send_further(&outbox, &sdk, &wallet, id, 1).await));
    store.mark_applied(id, 9).expect("closed");
    assert!(refused(send_further(&outbox, &sdk, &wallet, id, 1).await));
    assert_eq!(stored(&*store, id).attempts.len(), 1);

    // Its kind takes no further attempt.
    let id = dispatched_on_asset_lock(&*store, wallet_id, probe(Attribution::Unknown), 1);
    assert!(refused(send_further(&outbox, &sdk, &wallet, id, 1).await));
    assert_eq!(stored(&*store, id).attempts.len(), 1);

    // It is still a reservation: its first send claims the dispatch.
    let id = inserted(
        &*store,
        NewOperation {
            kind: further_probe(Attribution::Unknown),
            ..operation(wallet_id, "reserved", &[out_point_gate(3)])
        },
    );
    assert!(refused(send_further(&outbox, &sdk, &wallet, id, 3).await));
    assert!(stored(&*store, id).attempts.is_empty());

    // Refused before the claim, so before any dispatch.
    assert!(!store.calls().contains(&"note_delivery"));
}

#[tokio::test]
async fn should_send_nothing_of_a_further_attempt_the_store_could_not_keep_or_claim() {
    let (outbox, store) = engine();
    let Registered {
        manager: _manager,
        wallet,
    } = registered().await;
    let wallet_id = wallet.wallet_id();
    let (sdk, _port) = sdk_refusing_connections();
    let id = dispatched_asset_lock_operation(&store, wallet_id);

    store.fail("record_attempt");
    let sent = send_further(&outbox, &sdk, &wallet, id, 1).await;
    assert!(
        matches!(
            sent,
            Err(FurtherAttemptError::Store(OutboxStoreError::Storage(_)))
        ),
        "{sent:?}"
    );
    assert_eq!(stored(&*store, id).attempts.len(), 1);

    // The bytes are kept and the claim is not: nothing was sent, and they
    // are the latest attempt.
    store.fail("note_delivery");
    let sent = send_further(&outbox, &sdk, &wallet, id, 1).await;
    assert!(
        matches!(
            sent,
            Err(FurtherAttemptError::Store(OutboxStoreError::Storage(_)))
        ),
        "{sent:?}"
    );
    store.heal();
    let record = stored(&*store, id);
    assert_eq!(record.attempts.len(), 2);
    assert_eq!(record.attempts[1], asset_lock_attempt_at(&sdk));

    // Which the resume loop's send then hands to the network.
    outbox
        .rebroadcast_once(&sdk, &wallet, id)
        .await
        .expect("rebroadcast");
    let record = stored(&*store, id);
    assert_eq!(record.attempts[1].dispatch, DispatchState::MaybeSent);
    assert_eq!(record.rebroadcasts, 1);
}

/// The further attempt [`send_further`] records over the outpoint numbered
/// 1, before any dispatch.
fn asset_lock_attempt_at(sdk: &dash_sdk::Sdk) -> Attempt {
    Attempt {
        protocol_version: sdk.version().protocol_version,
        ..asset_lock_attempt(1, 1)
    }
}

#[tokio::test]
async fn should_send_no_further_attempt_for_another_wallet_or_a_removed_one() {
    let (outbox, store) = engine();
    let Registered { manager, wallet } = registered().await;
    let wallet_id = wallet.wallet_id();
    let (sdk, _port) = sdk_refusing_connections();

    let others = dispatched_asset_lock_operation(&store, OTHER_WALLET);
    let sent = send_further(&outbox, &sdk, &wallet, others, 1).await;
    assert!(
        matches!(sent, Err(FurtherAttemptError::OtherWallet)),
        "{sent:?}"
    );

    let unknown = OperationId([9; 16]);
    let sent = send_further(&outbox, &sdk, &wallet, unknown, 1).await;
    assert!(
        matches!(
            sent,
            Err(FurtherAttemptError::Store(OutboxStoreError::NotFound(id))) if id == unknown
        ),
        "{sent:?}"
    );

    let id = dispatched_asset_lock_operation(&store, wallet_id);
    let before = store.calls().len();
    manager.remove_wallet(&wallet_id).await.expect("remove");
    // Through the handle taken before the removal.
    let sent = send_further(&outbox, &sdk, &wallet, id, 1).await;
    assert!(
        matches!(sent, Err(FurtherAttemptError::WalletRemoved)),
        "{sent:?}"
    );

    assert!(store.calls()[before..].is_empty());
    assert_eq!(stored(&*store, id).attempts.len(), 1);
    assert_eq!(stored(&*store, others).attempts.len(), 1);
}

/// The first send may still be waiting for its node when the operation is
/// signed again. What that node answers says nothing of the further attempt.
#[tokio::test]
async fn should_drop_what_the_send_of_an_earlier_attempt_proves_once_a_further_one_is_recorded() {
    let (outbox, store) = engine();
    let Registered {
        manager: _manager,
        wallet,
    } = registered().await;
    let (sdk, _port) = sdk_refusing_connections();
    let id = dispatched_asset_lock_operation(&store, wallet.wallet_id());
    let further = send_further(&outbox, &sdk, &wallet, id, 1)
        .await
        .expect("sent");
    let deliveries = || {
        stored(&*store, id)
            .attempts
            .iter()
            .map(|attempt| attempt.dispatch)
            .collect::<Vec<_>>()
    };

    for late in [DispatchState::Admitted, DispatchState::Refused] {
        outbox.note_delivery(id, &asset_lock_attempt(1, 0).hash, late);
        assert_eq!(
            deliveries(),
            [DispatchState::MaybeSent, DispatchState::MaybeSent]
        );
    }

    outbox.note_delivery(id, &further.hash, DispatchState::Refused);
    assert_eq!(
        deliveries(),
        [DispatchState::MaybeSent, DispatchState::Refused]
    );
}

/// A look of the resume loop finds a further attempt on its way. It sends
/// nothing beside it and counts nothing, so the next look sends the bytes.
#[tokio::test]
async fn should_not_send_a_further_attempt_again_while_it_is_being_sent() {
    let (outbox, store) = engine();
    let outbox = Arc::new(outbox);
    let Registered {
        manager: _manager,
        wallet,
    } = registered().await;
    let (sdk, _port) = sdk_refusing_connections();
    let id = dispatched_asset_lock_operation(&store, wallet.wallet_id());
    let skipped = Arc::new(AtomicUsize::new(0));
    outbox.on_stage({
        let (engine, skipped) = (Arc::downgrade(&outbox), Arc::clone(&skipped));
        let (sdk, wallet) = (sdk.clone(), Arc::clone(&wallet));
        move |stage| {
            if stage != Stage::DispatchClaimed {
                return;
            }
            let engine = engine.upgrade().expect("the engine");
            let look = engine
                .rebroadcast_if_due(&sdk, &wallet, id, &ResumePolicy::DEFAULT, u64::MAX)
                .now_or_never();
            if matches!(look, Some(Ok(None))) {
                skipped.fetch_add(1, Ordering::SeqCst);
            }
        }
    });

    send_further(&outbox, &sdk, &wallet, id, 1)
        .await
        .expect("sent");

    assert_eq!(skipped.load(Ordering::SeqCst), 1);
    assert_eq!(stored(&*store, id).rebroadcasts, 0);
    let next_look = outbox
        .rebroadcast_if_due(&sdk, &wallet, id, &ResumePolicy::DEFAULT, u64::MAX)
        .await
        .expect("looked");
    assert!(next_look.is_some());
    assert_eq!(stored(&*store, id).rebroadcasts, 1);
}

/// What a resolver stores when it finds that the earlier attempt failed and
/// was paid for.
const ATTEMPT_FAILED_PAID: OperationState = OperationState::AttemptFailedPaid {
    height: 30,
    code: 1_005,
};

/// The earlier attempt can be found to have failed while the further one is
/// being sent. The further one could pay again, so no dispatch of it follows,
/// and nothing is left to wait for.
#[tokio::test]
async fn should_send_nothing_of_a_further_attempt_once_the_earlier_one_failed_paid() {
    let (outbox, store) = engine();
    let Registered {
        manager: _manager,
        wallet,
    } = registered().await;
    let (sdk, _port) = sdk_refusing_connections();
    let id = dispatched_asset_lock_operation(&store, wallet.wallet_id());
    let found = store.clone();
    outbox.on_stage(move |stage| {
        if stage == Stage::DispatchClaimed {
            found.set_outcome(id, ATTEMPT_FAILED_PAID).expect("found");
        }
    });

    let sent = send_further(&outbox, &sdk, &wallet, id, 1).await;

    assert!(
        matches!(
            sent,
            Err(FurtherAttemptError::Store(OutboxStoreError::NotAllowed {
                state: ATTEMPT_FAILED_PAID,
                ..
            }))
        ),
        "{sent:?}"
    );
    assert_eq!(
        stored(&*store, id).attempts[1].dispatch,
        DispatchState::NotYet
    );
    let resolution = outbox
        .resolve(
            &ScriptedReads::in_block(1_005, 30).of_only(asset_lock_attempt(1, 0).hash),
            &wallet,
            id,
            None,
        )
        .await
        .expect("resolved");
    assert!(
        matches!(
            resolution,
            Resolution::Closed(OperationState::FailedPaid { .. })
        ),
        "{resolution:?}"
    );
}

/// After a dispatch that may have reached a node, the attempt is reported as
/// one that may execute and not as unsent.
#[tokio::test]
async fn should_dispatch_a_further_attempt_no_more_once_the_earlier_one_failed_paid() {
    let (outbox, store) = engine();
    let Registered {
        manager: _manager,
        wallet,
    } = registered().await;
    let (sdk, _port) = sdk_refusing_connections();
    let id = dispatched_asset_lock_operation(&store, wallet.wallet_id());
    let reads = AtomicUsize::new(0);
    store.after("get", move |store| {
        // The send reads the record before it adds the attempt, and then
        // before each dispatch.
        if reads.fetch_add(1, Ordering::SeqCst) == 1 {
            store.set_outcome(id, ATTEMPT_FAILED_PAID).expect("found");
        }
    });

    let sent = send_further(&outbox, &sdk, &wallet, id, 1)
        .await
        .expect("one dispatch");

    assert!(
        matches!(
            &sent.delivery,
            SentDelivery::MaybeDelivered(dash_sdk::Error::Generic(why))
                if why.contains("after an attempt failed and was paid for")
        ),
        "{sent:?}"
    );
}

/// Another request of the wallet, and the same request of another wallet, have turns of their own.
#[test]
fn should_admit_a_call_that_does_not_wait_only_while_no_other_holds_the_turn() {
    let (outbox, _) = engine();
    let intent = || IntentKey::new("intent");
    let admit = |wallet_id, intent_key| outbox.try_admit(wallet_id, intent_key).unwrap();

    let first = admit(WALLET, intent()).expect("free");
    assert!(first.earlier().is_empty());
    assert!(admit(WALLET, intent()).is_none());
    assert!(admit(WALLET, IntentKey::new("another")).is_some());
    assert!(admit(OTHER_WALLET, intent()).is_some());

    let operation = outbox
        .reserve_admitted(first, probe(Attribution::Unknown), vec![gate(1)])
        .unwrap();
    let second = admit(WALLET, intent()).expect("the first is recorded");
    assert_eq!(second.earlier(), [operation.id()]);

    drop(second);
    assert!(admit(WALLET, intent()).is_some());
}
