//! What every store of pending operations does, run against each of them.

use std::sync::{Arc, Barrier};
use std::thread;

use dashcore::Network;

use super::{
    attempt, dispatched, gate, inserted, operation, probe, stored, CREATED_AT, OTHER_WALLET, WALLET,
};
use crate::outbox::kind::Attribution;
use crate::outbox::record::{
    Attempt, DispatchState, LandedBy, NewOperation, OperationState, OperationSummary,
};
use crate::outbox::row::{HostOutboxStore, MemoryRows};
use crate::outbox::sqlite_store::SqliteOutboxStore;
use crate::outbox::store::{InMemoryOutboxStore, InsertOutcome, OutboxStore, OutboxStoreError};

const LANDED: OperationState = OperationState::Landed {
    height: 100,
    by: LandedBy::Hash,
};

fn should_refuse_a_second_open_operation_with_the_same_intent_key_and_name_its_holder(
    store: Arc<dyn OutboxStore>,
) {
    let first = inserted(&*store, operation(WALLET, "top-up:1", &[]));

    let second = store
        .insert(operation(WALLET, "top-up:1", &[gate(9)]))
        .expect("insert");

    assert_eq!(second, InsertOutcome::IntentHeld { by: first });
    assert_eq!(store.gate_holder(WALLET, &[gate(9)]).expect("holder"), None);
}

fn should_keep_an_intent_key_free_for_another_wallet(store: Arc<dyn OutboxStore>) {
    inserted(&*store, operation(WALLET, "top-up:1", &[gate(1)]));

    let other = store
        .insert(operation(OTHER_WALLET, "top-up:1", &[gate(1)]))
        .expect("insert");

    assert!(matches!(other, InsertOutcome::Inserted(_)));
}

fn should_refuse_an_operation_whose_gate_another_open_operation_holds(store: Arc<dyn OutboxStore>) {
    let first = inserted(&*store, operation(WALLET, "top-up:1", &[gate(1), gate(2)]));

    let second = store
        .insert(operation(WALLET, "transfer", &[gate(3), gate(2)]))
        .expect("insert");

    assert_eq!(
        second,
        InsertOutcome::GateHeld {
            gate: gate(2),
            by: first
        }
    );
    // The refused operation took nothing.
    assert_eq!(store.gate_holder(WALLET, &[gate(3)]).expect("holder"), None);
    assert_eq!(
        store
            .gate_holder(WALLET, &[gate(3), gate(1)])
            .expect("holder"),
        Some((gate(1), first))
    );
}

fn should_let_exactly_one_of_two_concurrent_inserts_with_the_same_intent_key_win(
    store: Arc<dyn OutboxStore>,
) {
    let barrier = Arc::new(Barrier::new(2));
    let taps: Vec<_> = (0..2)
        .map(|_| {
            let (store, barrier) = (Arc::clone(&store), Arc::clone(&barrier));
            thread::spawn(move || {
                barrier.wait();
                store
                    .insert(operation(WALLET, "top-up:1", &[gate(1)]))
                    .expect("insert")
            })
        })
        .collect();
    let outcomes: Vec<InsertOutcome> = taps
        .into_iter()
        .map(|tap| tap.join().expect("join"))
        .collect();

    let won: Vec<_> = outcomes
        .iter()
        .filter(|outcome| matches!(outcome, InsertOutcome::Inserted(_)))
        .collect();
    assert_eq!(won.len(), 1, "{outcomes:?}");
    assert_eq!(store.open_operations(WALLET).expect("open").len(), 1);
}

fn should_release_the_intent_key_and_the_gates_when_an_operation_is_closed(
    store: Arc<dyn OutboxStore>,
) {
    let id = dispatched(&*store, WALLET, probe(Attribution::Unknown));
    store.set_outcome(id, LANDED).expect("set outcome");
    // Known, and not yet in the wallet's state: still open.
    assert_eq!(
        store
            .insert(operation(WALLET, "intent", &[]))
            .expect("insert"),
        InsertOutcome::IntentHeld { by: id }
    );
    assert_eq!(
        store.gate_holder(WALLET, &[gate(1)]).expect("holder"),
        Some((gate(1), id))
    );

    store
        .mark_applied(id, CREATED_AT + 5)
        .expect("mark applied");

    assert_eq!(store.gate_holder(WALLET, &[gate(1)]).expect("holder"), None);
    assert!(store.open_operations(WALLET).expect("open").is_empty());
    let closed = stored(&*store, id);
    assert!(closed.applied);
    assert_eq!(closed.state, LANDED);
    assert_eq!(closed.closed_at, Some(CREATED_AT + 5));
    assert!(matches!(
        store
            .insert(operation(WALLET, "intent", &[gate(1)]))
            .expect("insert"),
        InsertOutcome::Inserted(_)
    ));
}

fn should_withdraw_a_recorded_operation_with_its_gates(store: Arc<dyn OutboxStore>) {
    let id = inserted(&*store, operation(WALLET, "top-up:1", &[gate(1)]));

    store.withdraw(id).expect("withdraw");

    assert_eq!(store.get(id).expect("get"), None);
    assert_eq!(store.gate_holder(WALLET, &[gate(1)]).expect("holder"), None);
    assert!(matches!(
        store.withdraw(id),
        Err(OutboxStoreError::NotFound(missing)) if missing == id
    ));
}

fn should_keep_the_bytes_and_the_delivery_of_an_attempt(store: Arc<dyn OutboxStore>) {
    let id = dispatched(&*store, WALLET, probe(Attribution::Unknown));
    store
        .note_delivery(id, DispatchState::Admitted)
        .expect("note delivery");
    store
        .note_rebroadcast(id, CREATED_AT + 9)
        .expect("note rebroadcast");

    let record = stored(&*store, id);

    assert_eq!(record.state, OperationState::Dispatched);
    assert_eq!(
        record.attempts,
        vec![Attempt {
            dispatch: DispatchState::Admitted,
            ..attempt()
        }]
    );
    assert_eq!(record.rebroadcasts, 1);
    assert_eq!(record.last_attempt_at, Some(CREATED_AT + 9));
    assert_eq!(record.gates, vec![gate(1)]);
    assert_eq!(record.kind, probe(Attribution::Unknown));
}

fn should_refuse_a_change_the_state_of_an_operation_does_not_allow(store: Arc<dyn OutboxStore>) {
    let not_allowed = |result: Result<(), OutboxStoreError>| {
        matches!(result, Err(OutboxStoreError::NotAllowed { .. }))
    };

    let recorded = inserted(&*store, operation(WALLET, "recorded", &[]));
    // Nothing to dispatch yet, and nothing dispatched to have an outcome.
    assert!(not_allowed(store.claim_dispatch(recorded, CREATED_AT)));
    assert!(not_allowed(store.set_outcome(recorded, LANDED)));
    assert!(not_allowed(store.mark_applied(recorded, CREATED_AT)));
    assert_eq!(stored(&*store, recorded).state, OperationState::Recorded);

    let id = dispatched(&*store, WALLET, probe(Attribution::Unknown));
    // Its bytes may be out: no second attempt, no close without an outcome,
    // and no outcome that is not final.
    assert!(not_allowed(store.record_attempt(id, attempt())));
    assert!(not_allowed(store.mark_applied(id, CREATED_AT)));
    assert!(not_allowed(store.set_outcome(id, OperationState::Recorded)));
    store.set_outcome(id, LANDED).expect("set outcome");
    // The same outcome again changes nothing; another one is refused, and so
    // is withdrawing what is known to have landed.
    store.set_outcome(id, LANDED).expect("set the same outcome");
    assert!(not_allowed(store.set_outcome(
        id,
        OperationState::Unattributed {
            consumed_by_height: 7
        }
    )));
    assert!(not_allowed(store.withdraw(id)));
    assert_eq!(stored(&*store, id).state, LANDED);
}

fn should_answer_not_found_for_a_write_to_a_purged_operation(store: Arc<dyn OutboxStore>) {
    let recorded = inserted(&*store, operation(WALLET, "recorded", &[]));
    let id = dispatched(&*store, WALLET, probe(Attribution::Unknown));

    assert_eq!(store.purge_wallet(WALLET).expect("purge"), 2);

    let not_found =
        |result: Result<(), OutboxStoreError>| matches!(result, Err(OutboxStoreError::NotFound(_)));
    assert!(not_found(store.record_attempt(recorded, attempt())));
    assert!(not_found(store.claim_dispatch(recorded, CREATED_AT)));
    assert!(not_found(store.note_delivery(id, DispatchState::Admitted)));
    assert!(not_found(store.set_outcome(id, LANDED)));
    assert!(not_found(store.mark_applied(id, CREATED_AT)));
    assert!(not_found(store.note_rebroadcast(id, CREATED_AT)));
    assert!(not_found(store.withdraw(id)));
    assert_eq!(store.get(id).expect("get"), None);
}

fn should_purge_one_wallets_operations_and_leave_another_wallets(store: Arc<dyn OutboxStore>) {
    dispatched(&*store, WALLET, probe(Attribution::Unknown));
    let closed = inserted(&*store, operation(WALLET, "closed", &[gate(2)]));
    store.record_attempt(closed, attempt()).expect("attempt");
    store.claim_dispatch(closed, CREATED_AT).expect("claim");
    store.set_outcome(closed, LANDED).expect("outcome");
    store.mark_applied(closed, CREATED_AT).expect("applied");
    let kept = dispatched(&*store, OTHER_WALLET, probe(Attribution::Unknown));

    // Open and closed alike.
    assert_eq!(store.purge_wallet(WALLET).expect("purge"), 2);

    assert!(store.open_operations(WALLET).expect("open").is_empty());
    assert_eq!(store.get(closed).expect("get"), None);
    assert_eq!(store.gate_holder(WALLET, &[gate(1)]).expect("holder"), None);
    assert_eq!(
        store.gate_holder(OTHER_WALLET, &[gate(1)]).expect("holder"),
        Some((gate(1), kept))
    );
    assert_eq!(stored(&*store, kept).attempts.len(), 1);
    assert_eq!(store.purge_wallet(WALLET).expect("purge again"), 0);
}

fn should_list_the_open_operations_of_a_wallet_oldest_first(store: Arc<dyn OutboxStore>) {
    let mut later = operation(WALLET, "later", &[]);
    later.created_at = CREATED_AT + 10;
    let later = inserted(&*store, later);
    let earlier = inserted(&*store, operation(WALLET, "earlier", &[]));
    inserted(&*store, operation(OTHER_WALLET, "other", &[]));

    let open: Vec<_> = store
        .open_operations(WALLET)
        .expect("open")
        .into_iter()
        .map(|operation| operation.id)
        .collect();

    assert_eq!(open, vec![earlier, later]);
}

fn should_close_an_abandoned_operation_and_release_what_it_held(store: Arc<dyn OutboxStore>) {
    let id = dispatched(&*store, WALLET, probe(Attribution::Unknown));
    let at = CREATED_AT + 500;

    store.abandon(WALLET, id, at).expect("abandoned");

    let record = stored(&*store, id);
    assert_eq!(record.state, OperationState::Abandoned { at });
    assert_eq!(record.closed_at, Some(at));
    assert!(!record.is_open() && !record.applied);
    // Its bytes are kept: they may still be what executed.
    assert_eq!(record.attempts.len(), 1);
    assert!(store.open_operations(WALLET).expect("open").is_empty());
    assert_eq!(store.gate_holder(WALLET, &[gate(1)]).expect("holder"), None);
    assert!(matches!(
        store
            .insert(operation(WALLET, "intent", &[gate(1)]))
            .expect("insert"),
        InsertOutcome::Inserted(_)
    ));
    // Nothing more becomes of it.
    let not_allowed = |result: Result<(), OutboxStoreError>| {
        matches!(result, Err(OutboxStoreError::NotAllowed { .. }))
    };
    assert!(not_allowed(store.abandon(WALLET, id, at + 1)));
    assert!(not_allowed(store.set_outcome(id, LANDED)));
    assert!(not_allowed(store.mark_applied(id, at + 1)));
    assert!(not_allowed(store.note_rebroadcast(id, at + 1)));
    assert_eq!(stored(&*store, id).state, OperationState::Abandoned { at });
}

fn should_abandon_only_a_dispatched_operation_of_the_wallet_named(store: Arc<dyn OutboxStore>) {
    let recorded = inserted(&*store, operation(WALLET, "signing", &[gate(2)]));
    let decided = dispatched(&*store, WALLET, probe(Attribution::Unknown));
    store.set_outcome(decided, LANDED).expect("outcome");
    let others = inserted(&*store, operation(OTHER_WALLET, "theirs", &[gate(3)]));
    store.record_attempt(others, attempt()).expect("attempt");
    store.claim_dispatch(others, CREATED_AT + 1).expect("claim");

    assert!(matches!(
        store.abandon(WALLET, recorded, CREATED_AT + 9),
        Err(OutboxStoreError::NotAllowed { .. })
    ));
    assert!(matches!(
        store.abandon(WALLET, decided, CREATED_AT + 9),
        Err(OutboxStoreError::NotAllowed { .. })
    ));
    assert!(matches!(
        store.abandon(WALLET, others, CREATED_AT + 9),
        Err(OutboxStoreError::NotFound(_))
    ));
    assert_eq!(stored(&*store, recorded).state, OperationState::Recorded);
    assert_eq!(stored(&*store, decided).state, LANDED);
    assert_eq!(stored(&*store, others).state, OperationState::Dispatched);
}

fn should_list_every_operation_of_a_wallet_open_or_closed(store: Arc<dyn OutboxStore>) {
    let closed = dispatched(&*store, WALLET, probe(Attribution::Unknown));
    store.set_outcome(closed, LANDED).expect("outcome");
    store
        .mark_applied(closed, CREATED_AT + 60)
        .expect("applied");
    let open = inserted(
        &*store,
        NewOperation {
            created_at: CREATED_AT + 100,
            ..operation(WALLET, "later", &[gate(2)])
        },
    );
    inserted(&*store, operation(OTHER_WALLET, "theirs", &[]));

    let all = store.summaries(WALLET).expect("listed");

    assert_eq!(
        all.iter().map(|summary| summary.id).collect::<Vec<_>>(),
        [closed, open]
    );
    assert_eq!(all[0], OperationSummary::of(&stored(&*store, closed)));
    assert_eq!(all[1], OperationSummary::of(&stored(&*store, open)));
    assert!(!all[0].open && all[0].applied && all[0].readable);
    assert_eq!(all[0].state, Some(LANDED));
    assert_eq!(all[0].closed_at, Some(CREATED_AT + 60));
    assert!(all[1].open && !all[1].applied);
    assert_eq!(all[1].state, Some(OperationState::Recorded));
}

macro_rules! for_every_store {
    ($($test:ident,)*) => {
        mod in_memory {
            use super::*;

            $(
                #[test]
                fn $test() {
                    super::$test(Arc::new(InMemoryOutboxStore::new()));
                }
            )*
        }

        mod host_rows {
            use super::*;

            $(
                #[test]
                fn $test() {
                    super::$test(Arc::new(HostOutboxStore::new(Arc::new(
                        MemoryRows::default(),
                    ))));
                }
            )*
        }

        mod sqlite {
            use super::*;

            $(
                #[test]
                fn $test() {
                    let directory = tempfile::tempdir().expect("a directory");
                    let store = SqliteOutboxStore::open_path(
                        &directory.path().join("pending.sqlite"),
                        Network::Testnet,
                    )
                    .expect("open");
                    super::$test(Arc::new(store));
                }
            )*
        }
    };
}

for_every_store!(
    should_refuse_a_second_open_operation_with_the_same_intent_key_and_name_its_holder,
    should_keep_an_intent_key_free_for_another_wallet,
    should_refuse_an_operation_whose_gate_another_open_operation_holds,
    should_let_exactly_one_of_two_concurrent_inserts_with_the_same_intent_key_win,
    should_release_the_intent_key_and_the_gates_when_an_operation_is_closed,
    should_withdraw_a_recorded_operation_with_its_gates,
    should_keep_the_bytes_and_the_delivery_of_an_attempt,
    should_refuse_a_change_the_state_of_an_operation_does_not_allow,
    should_answer_not_found_for_a_write_to_a_purged_operation,
    should_purge_one_wallets_operations_and_leave_another_wallets,
    should_list_the_open_operations_of_a_wallet_oldest_first,
    should_close_an_abandoned_operation_and_release_what_it_held,
    should_abandon_only_a_dispatched_operation_of_the_wallet_named,
    should_list_every_operation_of_a_wallet_open_or_closed,
);
