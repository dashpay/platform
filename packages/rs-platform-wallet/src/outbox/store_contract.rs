//! What every store of pending operations does: the tests an implementation
//! of [`OutboxStore`] passes, and what they are built from.
//!
//! A store runs them against itself with
//! [`outbox_store_contract_tests!`](crate::outbox_store_contract_tests),
//! giving it a function that builds an empty store for one test. What a store does
//! across a restart, and with a record it cannot read, depends on how it
//! keeps its records, so each store tests that itself, with the builders
//! here.

use std::sync::Barrier;
use std::thread;

use dpp::address_funds::PlatformAddress;
use dpp::dashcore::{OutPoint, Txid};
use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use dpp::identity::state_transition::asset_lock_proof::AssetLockProof;
use dpp::prelude::{Identifier, UserFeeIncrease};
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
use dpp::state_transition::identity_topup_transition::v0::IdentityTopUpTransitionV0;
use dpp::state_transition::identity_topup_transition::IdentityTopUpTransition;
use dpp::state_transition::StateTransition;
use dpp::util::hash::hash_single;
use dpp::version::PlatformVersion;

use super::kind::{Attribution, OperationKind, Probe};
use super::policy::MAX_ATTEMPTS;
use super::record::{
    Attempt, CannotLandReason, DispatchState, Gate, IntentKey, LandedBy, NewOperation, OperationId,
    OperationState, OperationSummary, PendingOperation, PAID_FAILURE_CODE_NOT_KNOWN,
};
use super::store::{InsertOutcome, OutboxStore, OutboxStoreError};
use crate::wallet::platform_wallet::WalletId;

/// A wallet id.
pub const WALLET: WalletId = [1; 32];
/// Another wallet id.
pub const OTHER_WALLET: WalletId = [2; 32];
/// When the test operations are recorded.
pub const CREATED_AT: u64 = 1_800_000_000;

/// A probe kind whose handler answers `attribution` and stores nothing.
pub fn probe(attribution: Attribution) -> OperationKind {
    OperationKind::Probe(Probe {
        attribution,
        stores: false,
        further_attempts: false,
    })
}

/// A probe kind whose handler answers `attribution` and stores a changeset
/// when it applies an outcome.
pub fn storing_probe(attribution: Attribution) -> OperationKind {
    OperationKind::Probe(Probe {
        attribution,
        stores: true,
        further_attempts: false,
    })
}

/// A probe kind that takes a further attempt after its dispatch, whose
/// handler answers `attribution` and stores nothing.
pub fn further_probe(attribution: Attribution) -> OperationKind {
    OperationKind::Probe(Probe {
        attribution,
        stores: false,
        further_attempts: true,
    })
}

/// The asset lock outpoint numbered `n`.
pub fn out_point(n: u8) -> OutPoint {
    OutPoint::new(Txid::from_byte_array([n; 32]), u32::from(n))
}

/// The gate on the asset lock outpoint numbered `n`.
pub fn out_point_gate(n: u8) -> Gate {
    Gate::AssetLockOutPoint(out_point(n))
}

/// A transition that spends the asset lock outpoint numbered `n`. Each
/// `user_fee_increase` gives other bytes over the same outpoint, as a
/// transition signed again does.
pub fn asset_lock_transition(n: u8, user_fee_increase: UserFeeIncrease) -> StateTransition {
    IdentityTopUpTransition::V0(IdentityTopUpTransitionV0 {
        asset_lock_proof: AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: 1,
            out_point: out_point(n),
        }),
        identity_id: Identifier::from([7; 32]),
        user_fee_increase,
        signature: Default::default(),
    })
    .into()
}

/// The attempt [`asset_lock_transition`] is recorded as.
pub fn asset_lock_attempt(n: u8, user_fee_increase: UserFeeIncrease) -> Attempt {
    let bytes = asset_lock_transition(n, user_fee_increase)
        .serialize_to_bytes()
        .expect("serialize");
    Attempt {
        hash: hash_single(&bytes),
        witness: None,
        bytes,
        protocol_version: PlatformVersion::latest().protocol_version,
        dispatch: DispatchState::NotYet,
    }
}

/// Record an operation of `wallet_id` with `kind` that holds the asset lock
/// outpoint numbered `n`, and bring it to [`OperationState::Dispatched`]
/// with one attempt that spends the outpoint.
pub fn dispatched_on_asset_lock(
    store: &dyn OutboxStore,
    wallet_id: WalletId,
    kind: OperationKind,
    n: u8,
) -> OperationId {
    let id = inserted(
        store,
        NewOperation {
            kind,
            ..operation(wallet_id, "intent", &[out_point_gate(n)])
        },
    );
    store
        .record_attempt(id, asset_lock_attempt(n, 0))
        .expect("record attempt");
    store
        .claim_dispatch(id, CREATED_AT + 1)
        .expect("claim dispatch");
    id
}

/// Whether the store refused the change as one the record does not allow.
fn not_allowed(result: Result<(), OutboxStoreError>) -> bool {
    matches!(result, Err(OutboxStoreError::NotAllowed { .. }))
}

/// The gate on the Platform address numbered `n`.
pub fn gate(n: u8) -> Gate {
    Gate::PlatformAddress(PlatformAddress::P2pkh([n; 20]))
}

/// An operation of `wallet_id` to record.
pub fn operation(wallet_id: WalletId, intent: &str, gates: &[Gate]) -> NewOperation {
    NewOperation {
        wallet_id,
        kind: probe(Attribution::Unknown),
        intent_key: IntentKey::new(intent),
        gates: gates.to_vec(),
        created_at: CREATED_AT,
    }
}

/// Record `new`, which nothing refuses.
pub fn inserted(store: &dyn OutboxStore, new: NewOperation) -> OperationId {
    match store.insert(new).expect("insert") {
        InsertOutcome::Inserted(id) => id,
        refused => panic!("expected the insert to be taken, got {refused:?}"),
    }
}

/// A transition that is broadcast in every build and spends from no Platform
/// address.
pub fn transition() -> StateTransition {
    IdentityCreditWithdrawalTransitionV1 {
        amount: 1_000_000,
        nonce: 1,
        ..Default::default()
    }
    .into()
}

/// The attempt [`transition`] is recorded as.
pub fn attempt() -> Attempt {
    let bytes = transition().serialize_to_bytes().expect("serialize");
    Attempt {
        hash: hash_single(&bytes),
        witness: None,
        bytes,
        protocol_version: 12,
        dispatch: DispatchState::NotYet,
    }
}

/// Record an operation of `wallet_id` with `kind` and bring it to
/// [`OperationState::Dispatched`], as a send that claimed its dispatch
/// leaves it.
pub fn dispatched(
    store: &dyn OutboxStore,
    wallet_id: WalletId,
    kind: OperationKind,
) -> OperationId {
    let id = inserted(
        store,
        NewOperation {
            kind,
            ..operation(wallet_id, "intent", &[gate(1)])
        },
    );
    store.record_attempt(id, attempt()).expect("record attempt");
    store
        .claim_dispatch(id, CREATED_AT + 1)
        .expect("claim dispatch");
    id
}

/// The operation `id`, which the store holds.
pub fn stored(store: &dyn OutboxStore, id: OperationId) -> PendingOperation {
    store
        .get(id)
        .expect("get")
        .expect("the operation is stored")
}

const LANDED: OperationState = OperationState::Landed {
    height: 100,
    by: LandedBy::Hash,
};

pub fn should_refuse_a_second_open_operation_with_the_same_intent_key_and_name_its_holder(
    store: &dyn OutboxStore,
) {
    let first = inserted(store, operation(WALLET, "top-up:1", &[]));

    let second = store
        .insert(operation(WALLET, "top-up:1", &[gate(9)]))
        .expect("insert");

    assert_eq!(second, InsertOutcome::IntentHeld { by: first });
    assert_eq!(store.gate_holder(WALLET, &[gate(9)]).expect("holder"), None);
}

pub fn should_keep_an_intent_key_free_for_another_wallet(store: &dyn OutboxStore) {
    inserted(store, operation(WALLET, "top-up:1", &[gate(1)]));

    let other = store
        .insert(operation(OTHER_WALLET, "top-up:1", &[gate(1)]))
        .expect("insert");

    assert!(matches!(other, InsertOutcome::Inserted(_)));
}

pub fn should_refuse_an_operation_whose_gate_another_open_operation_holds(store: &dyn OutboxStore) {
    let first = inserted(store, operation(WALLET, "top-up:1", &[gate(1), gate(2)]));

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

pub fn should_let_exactly_one_of_two_concurrent_inserts_with_the_same_intent_key_win(
    store: &dyn OutboxStore,
) {
    let barrier = Barrier::new(2);
    let outcomes: Vec<InsertOutcome> = thread::scope(|scope| {
        let taps: Vec<_> = (0..2)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    store
                        .insert(operation(WALLET, "top-up:1", &[gate(1)]))
                        .expect("insert")
                })
            })
            .collect();
        taps.into_iter()
            .map(|tap| tap.join().expect("join"))
            .collect()
    });

    let won: Vec<_> = outcomes
        .iter()
        .filter(|outcome| matches!(outcome, InsertOutcome::Inserted(_)))
        .collect();
    assert_eq!(won.len(), 1, "{outcomes:?}");
    assert_eq!(store.open_operations(WALLET).expect("open").len(), 1);
}

pub fn should_release_the_intent_key_and_the_gates_when_an_operation_is_closed(
    store: &dyn OutboxStore,
) {
    let id = dispatched(store, WALLET, probe(Attribution::Unknown));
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
    let closed = stored(store, id);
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

pub fn should_withdraw_a_recorded_operation_with_its_gates(store: &dyn OutboxStore) {
    let id = inserted(store, operation(WALLET, "top-up:1", &[gate(1)]));

    store.withdraw(id).expect("withdraw");

    assert_eq!(store.get(id).expect("get"), None);
    assert_eq!(store.gate_holder(WALLET, &[gate(1)]).expect("holder"), None);
    assert!(matches!(
        store.withdraw(id),
        Err(OutboxStoreError::NotFound(missing)) if missing == id
    ));
}

pub fn should_keep_the_bytes_and_the_delivery_of_an_attempt(store: &dyn OutboxStore) {
    let id = dispatched(store, WALLET, probe(Attribution::Unknown));
    store
        .note_delivery(id, DispatchState::Admitted)
        .expect("note delivery");
    store
        .note_rebroadcast(id, CREATED_AT + 9)
        .expect("note rebroadcast");

    let record = stored(store, id);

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

pub fn should_refuse_an_attempt_whose_hash_is_not_the_hash_of_its_bytes(store: &dyn OutboxStore) {
    let id = inserted(store, operation(WALLET, "intent", &[]));
    let mut other_bytes = attempt();
    *other_bytes.bytes.last_mut().expect("bytes") ^= 1;

    assert!(matches!(
        store.record_attempt(id, other_bytes),
        Err(OutboxStoreError::NotAllowed { .. })
    ));

    // Nothing of it was kept, and the right pair is still accepted.
    assert!(stored(store, id).attempts.is_empty());
    store.record_attempt(id, attempt()).expect("attempt");

    // Before its first dispatch it holds one attempt: the send that stored
    // it claims the dispatch of the latest one.
    assert!(not_allowed(
        store.record_attempt(id, asset_lock_attempt(1, 0))
    ));
    assert_eq!(stored(store, id).attempts, [attempt()]);
}

pub fn should_refuse_an_attempt_that_is_already_dispatched(store: &dyn OutboxStore) {
    let id = inserted(store, operation(WALLET, "intent", &[]));

    for dispatch in [DispatchState::MaybeSent, DispatchState::Admitted] {
        assert!(matches!(
            store.record_attempt(
                id,
                Attempt {
                    dispatch,
                    ..attempt()
                }
            ),
            Err(OutboxStoreError::NotAllowed { .. })
        ));
    }

    assert!(stored(store, id).attempts.is_empty());
}

pub fn should_keep_an_operation_a_node_admitted(store: &dyn OutboxStore) {
    let not_allowed = |result: Result<(), OutboxStoreError>| {
        matches!(result, Err(OutboxStoreError::NotAllowed { .. }))
    };
    let id = dispatched(store, WALLET, probe(Attribution::Unknown));
    // Claimed, so it is not known to be unsent.
    assert!(not_allowed(store.note_delivery(id, DispatchState::NotYet)));
    store
        .note_delivery(id, DispatchState::Admitted)
        .expect("note delivery");

    // The admission is not taken back, so the record cannot be withdrawn
    // around it either.
    assert!(not_allowed(
        store.note_delivery(id, DispatchState::MaybeSent)
    ));
    assert!(not_allowed(store.withdraw(id)));

    let record = stored(store, id);
    assert_eq!(record.attempts[0].dispatch, DispatchState::Admitted);
    assert_eq!(
        store.gate_holder(WALLET, &[gate(1)]).expect("holder"),
        Some((gate(1), id))
    );
}

/// A node that keeps the bytes it refused can answer the next send of them as if it held them.
pub fn should_keep_the_refusal_of_an_attempt_whatever_a_later_send_is_answered(
    store: &dyn OutboxStore,
) {
    let not_allowed = |result: Result<(), OutboxStoreError>| {
        matches!(result, Err(OutboxStoreError::NotAllowed { .. }))
    };
    for admitted_first in [false, true] {
        let id = dispatched_on_asset_lock(store, WALLET, further_probe(Attribution::Unknown), 1);
        if admitted_first {
            store
                .note_delivery(id, DispatchState::Admitted)
                .expect("admitted");
        }

        store
            .note_delivery(id, DispatchState::Refused)
            .expect("refused");
        store
            .note_delivery(id, DispatchState::Admitted)
            .expect("a later admission is no error");

        assert_eq!(
            stored(store, id).attempts[0].dispatch,
            DispatchState::Refused
        );
        assert!(not_allowed(
            store.note_delivery(id, DispatchState::MaybeSent)
        ));
        // Another node may have taken the bytes.
        assert!(not_allowed(store.withdraw(id)));

        // The refusal is that attempt's alone.
        store
            .record_attempt(id, asset_lock_attempt(1, 1))
            .expect("a further attempt");
        assert!(not_allowed(store.note_delivery(id, DispatchState::Refused)));
        assert_eq!(
            stored(store, id)
                .attempts
                .iter()
                .map(|attempt| attempt.dispatch)
                .collect::<Vec<_>>(),
            [DispatchState::Refused, DispatchState::NotYet]
        );
        store.purge_wallet(WALLET).expect("purged");
    }
}

/// The send of a further attempt takes its claim back when it handed the bytes to no node. It
/// cannot say so for a rebroadcast of them, or against a node that answered.
pub fn should_take_back_the_claim_of_a_further_attempt_only_while_nothing_else_is_known_of_it(
    store: &dyn OutboxStore,
) {
    type Known = fn(&dyn OutboxStore, OperationId);
    let nothing_else: Known = |_, _| {};
    let rebroadcast: Known = |store, id| {
        store
            .note_rebroadcast(id, CREATED_AT + 9)
            .expect("rebroadcast")
    };
    let admitted: Known = |store, id| {
        store
            .note_delivery(id, DispatchState::Admitted)
            .expect("admitted")
    };
    let refused: Known = |store, id| {
        store
            .note_delivery(id, DispatchState::Refused)
            .expect("refused")
    };
    for (known, left) in [
        (nothing_else, DispatchState::NotYet),
        (rebroadcast, DispatchState::MaybeSent),
        (admitted, DispatchState::Admitted),
        (refused, DispatchState::Refused),
    ] {
        let id = dispatched_on_asset_lock(store, WALLET, further_probe(Attribution::Unknown), 1);
        store
            .record_attempt(id, asset_lock_attempt(1, 1))
            .expect("a further attempt");
        store
            .note_delivery(id, DispatchState::MaybeSent)
            .expect("claimed");
        known(store, id);

        let taken_back = store.note_delivery(id, DispatchState::NotYet);

        assert_eq!(taken_back.is_ok(), left == DispatchState::NotYet);
        let record = stored(store, id);
        assert_eq!(record.attempts[1].dispatch, left);
        // The earlier attempt may have reached a node all the same.
        assert_eq!(record.attempts[0].dispatch, DispatchState::MaybeSent);
        assert!(matches!(
            store.withdraw(id),
            Err(OutboxStoreError::NotAllowed { .. })
        ));
        store.purge_wallet(WALLET).expect("purged");
    }
}

pub fn should_refuse_a_change_the_state_of_an_operation_does_not_allow(store: &dyn OutboxStore) {
    let not_allowed = |result: Result<(), OutboxStoreError>| {
        matches!(result, Err(OutboxStoreError::NotAllowed { .. }))
    };

    let recorded = inserted(store, operation(WALLET, "recorded", &[]));
    // Nothing to dispatch yet, and nothing dispatched to have an outcome.
    assert!(not_allowed(store.claim_dispatch(recorded, CREATED_AT)));
    assert!(not_allowed(store.set_outcome(recorded, LANDED)));
    assert!(not_allowed(store.mark_applied(recorded, CREATED_AT)));
    assert_eq!(stored(store, recorded).state, OperationState::Recorded);

    let id = dispatched(store, WALLET, probe(Attribution::Unknown));
    // Its bytes may be out: no second attempt, no close without an outcome,
    // and no outcome that is not final.
    assert!(not_allowed(store.record_attempt(id, attempt())));
    assert!(not_allowed(store.mark_applied(id, CREATED_AT)));
    assert!(not_allowed(store.set_outcome(id, OperationState::Recorded)));
    // Abandoned is not an outcome: only `abandon` gives up, and it closes.
    assert!(not_allowed(
        store.set_outcome(id, OperationState::Abandoned)
    ));
    assert_eq!(stored(store, id).state, OperationState::Dispatched);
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
    assert_eq!(stored(store, id).state, LANDED);
}

pub fn should_read_back_each_outcome_as_it_was_set(store: &dyn OutboxStore) {
    let cannot_land = |reason| OperationState::CannotLand { reason };
    for outcome in [
        LANDED,
        OperationState::Landed {
            height: 101,
            by: LandedBy::Handler,
        },
        OperationState::FailedPaid {
            height: 102,
            code: u32::MAX,
        },
        cannot_land(CannotLandReason::AnchorExpired),
        cannot_land(CannotLandReason::InputUsed),
        cannot_land(CannotLandReason::EffectAbsent),
        OperationState::Unattributed {
            consumed_by_height: 103,
        },
    ] {
        let id = dispatched(store, WALLET, probe(Attribution::Unknown));
        store.set_outcome(id, outcome).expect("set outcome");
        assert_eq!(stored(store, id).state, outcome);
        // Closed, so the next one can take the intent key and the gate.
        store.mark_applied(id, CREATED_AT).expect("mark applied");
    }
}

pub fn should_answer_not_found_for_a_write_to_a_purged_operation(store: &dyn OutboxStore) {
    let recorded = inserted(store, operation(WALLET, "recorded", &[]));
    let id = dispatched(store, WALLET, probe(Attribution::Unknown));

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

pub fn should_purge_one_wallets_operations_and_leave_another_wallets(store: &dyn OutboxStore) {
    dispatched(store, WALLET, probe(Attribution::Unknown));
    let closed = inserted(store, operation(WALLET, "closed", &[gate(2)]));
    store.record_attempt(closed, attempt()).expect("attempt");
    store.claim_dispatch(closed, CREATED_AT).expect("claim");
    store.set_outcome(closed, LANDED).expect("outcome");
    store.mark_applied(closed, CREATED_AT).expect("applied");
    let kept = dispatched(store, OTHER_WALLET, probe(Attribution::Unknown));

    // Open and closed alike.
    assert_eq!(store.purge_wallet(WALLET).expect("purge"), 2);

    assert!(store.open_operations(WALLET).expect("open").is_empty());
    assert_eq!(store.get(closed).expect("get"), None);
    assert_eq!(store.gate_holder(WALLET, &[gate(1)]).expect("holder"), None);
    assert_eq!(
        store.gate_holder(OTHER_WALLET, &[gate(1)]).expect("holder"),
        Some((gate(1), kept))
    );
    assert_eq!(stored(store, kept).attempts.len(), 1);
    assert_eq!(store.purge_wallet(WALLET).expect("purge again"), 0);
}

pub fn should_list_the_open_operations_of_a_wallet_oldest_first(store: &dyn OutboxStore) {
    let mut later = operation(WALLET, "later", &[]);
    later.created_at = CREATED_AT + 10;
    let later = inserted(store, later);
    let earlier = inserted(store, operation(WALLET, "earlier", &[]));
    inserted(store, operation(OTHER_WALLET, "other", &[]));

    let open: Vec<_> = store
        .open_operations(WALLET)
        .expect("open")
        .into_iter()
        .map(|operation| operation.id)
        .collect();

    assert_eq!(open, vec![earlier, later]);
}

pub fn should_close_an_abandoned_operation_and_release_what_it_held(store: &dyn OutboxStore) {
    let id = dispatched(store, WALLET, probe(Attribution::Unknown));
    let at = CREATED_AT + 500;

    store.abandon(WALLET, id, at).expect("abandoned");

    let record = stored(store, id);
    assert_eq!(record.state, OperationState::Abandoned);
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
    let after = stored(store, id);
    assert_eq!(after.state, OperationState::Abandoned);
    assert_eq!(after.closed_at, Some(at));
}

pub fn should_abandon_only_a_dispatched_operation_of_the_wallet_named(store: &dyn OutboxStore) {
    let recorded = inserted(store, operation(WALLET, "signing", &[gate(2)]));
    let decided = dispatched(store, WALLET, probe(Attribution::Unknown));
    store.set_outcome(decided, LANDED).expect("outcome");
    let others = inserted(store, operation(OTHER_WALLET, "theirs", &[gate(3)]));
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
    assert_eq!(stored(store, recorded).state, OperationState::Recorded);
    assert_eq!(stored(store, decided).state, LANDED);
    assert_eq!(stored(store, others).state, OperationState::Dispatched);
}

pub fn should_list_every_operation_of_a_wallet_open_or_closed(store: &dyn OutboxStore) {
    let closed = dispatched(store, WALLET, probe(Attribution::Unknown));
    store.set_outcome(closed, LANDED).expect("outcome");
    store
        .mark_applied(closed, CREATED_AT + 60)
        .expect("applied");
    let open = inserted(
        store,
        NewOperation {
            created_at: CREATED_AT + 100,
            ..operation(WALLET, "later", &[gate(2)])
        },
    );
    inserted(store, operation(OTHER_WALLET, "theirs", &[]));

    let all = store.summaries(WALLET).expect("listed");

    assert_eq!(
        all.iter().map(|summary| summary.id).collect::<Vec<_>>(),
        [closed, open]
    );
    assert_eq!(all[0], OperationSummary::of(&stored(store, closed)));
    assert_eq!(all[1], OperationSummary::of(&stored(store, open)));
    assert!(!all[0].open && all[0].applied && all[0].readable);
    assert_eq!(all[0].state, Some(LANDED));
    assert_eq!(all[0].closed_at, Some(CREATED_AT + 60));
    assert!(all[1].open && !all[1].applied);
    assert_eq!(all[1].state, Some(OperationState::Recorded));
}

pub fn should_hold_an_asset_lock_outpoint_gate_until_the_operation_is_closed(
    store: &dyn OutboxStore,
) {
    let id = dispatched_on_asset_lock(store, WALLET, probe(Attribution::Unknown), 1);
    assert_eq!(stored(store, id).gates, vec![out_point_gate(1)]);

    // A second operation on the same outpoint is refused, by name.
    assert_eq!(
        store
            .insert(operation(WALLET, "another intent", &[out_point_gate(1)]))
            .expect("insert"),
        InsertOutcome::GateHeld {
            gate: out_point_gate(1),
            by: id
        }
    );
    assert_eq!(
        store
            .gate_holder(WALLET, &[out_point_gate(2), out_point_gate(1)])
            .expect("holder"),
        Some((out_point_gate(1), id))
    );
    // Another output of the same transaction is another resource, and so is
    // the same outpoint for another wallet.
    let same_transaction = Gate::AssetLockOutPoint(OutPoint::new(out_point(1).txid, 0));
    assert_eq!(
        store
            .gate_holder(WALLET, &[same_transaction])
            .expect("holder"),
        None
    );
    assert_eq!(
        store
            .gate_holder(OTHER_WALLET, &[out_point_gate(1)])
            .expect("holder"),
        None
    );

    store.set_outcome(id, LANDED).expect("outcome");
    store.mark_applied(id, CREATED_AT + 5).expect("closed");

    assert_eq!(
        store
            .gate_holder(WALLET, &[out_point_gate(1)])
            .expect("holder"),
        None
    );
    inserted(
        store,
        operation(WALLET, "another intent", &[out_point_gate(1)]),
    );
}

pub fn should_accept_a_further_attempt_on_a_dispatched_operation_that_allows_it(
    store: &dyn OutboxStore,
) {
    let id = dispatched_on_asset_lock(store, WALLET, further_probe(Attribution::Unknown), 1);
    store
        .note_rebroadcast(id, CREATED_AT + 9)
        .expect("rebroadcast");

    store
        .record_attempt(id, asset_lock_attempt(1, 1))
        .expect("a further attempt");

    let record = stored(store, id);
    assert_eq!(record.state, OperationState::Dispatched);
    assert_eq!(
        record.attempts,
        vec![
            Attempt {
                dispatch: DispatchState::MaybeSent,
                ..asset_lock_attempt(1, 0)
            },
            asset_lock_attempt(1, 1),
        ]
    );
    // The sends counted so far were of the earlier bytes.
    assert_eq!(record.rebroadcasts, 0);
    assert_eq!(record.gates, vec![out_point_gate(1)]);

    // What is noted of a delivery is noted of the latest attempt.
    store
        .note_delivery(id, DispatchState::Admitted)
        .expect("noted");
    let record = stored(store, id);
    assert_eq!(record.attempts[0].dispatch, DispatchState::MaybeSent);
    assert_eq!(record.attempts[1].dispatch, DispatchState::Admitted);
}

pub fn should_refuse_a_further_attempt_on_a_kind_that_does_not_allow_it(store: &dyn OutboxStore) {
    let id = dispatched_on_asset_lock(store, WALLET, probe(Attribution::Unknown), 1);

    assert!(not_allowed(
        store.record_attempt(id, asset_lock_attempt(1, 1))
    ));

    assert_eq!(stored(store, id).attempts.len(), 1);
}

pub fn should_refuse_an_attempt_that_spends_another_outpoint_than_the_operation_holds(
    store: &dyn OutboxStore,
) {
    let id = inserted(
        store,
        NewOperation {
            kind: further_probe(Attribution::Unknown),
            ..operation(WALLET, "intent", &[out_point_gate(1)])
        },
    );
    // The first attempt too: a later one is only safe beside it when both
    // spend the outpoint the operation holds.
    assert!(not_allowed(
        store.record_attempt(id, asset_lock_attempt(2, 0))
    ));
    assert!(not_allowed(store.record_attempt(id, attempt())));
    store
        .record_attempt(id, asset_lock_attempt(1, 0))
        .expect("the first attempt");
    store.claim_dispatch(id, CREATED_AT + 1).expect("claimed");

    assert!(not_allowed(
        store.record_attempt(id, asset_lock_attempt(2, 1))
    ));
    assert!(not_allowed(store.record_attempt(id, attempt())));
    assert_eq!(stored(store, id).attempts.len(), 1);

    // An operation that holds no outpoint, or more than one, takes none.
    for (intent, gates) in [
        ("no outpoint", vec![gate(1)]),
        ("two outpoints", vec![out_point_gate(3), out_point_gate(4)]),
    ] {
        let id = inserted(
            store,
            NewOperation {
                kind: further_probe(Attribution::Unknown),
                ..operation(WALLET, intent, &gates)
            },
        );
        assert!(
            not_allowed(store.record_attempt(id, asset_lock_attempt(3, 0))),
            "{intent}"
        );
    }
}

pub fn should_refuse_an_attempt_whose_bytes_are_already_recorded(store: &dyn OutboxStore) {
    let id = dispatched_on_asset_lock(store, WALLET, further_probe(Attribution::Unknown), 1);
    store
        .record_attempt(id, asset_lock_attempt(1, 1))
        .expect("a further attempt");

    for fee in [0, 1] {
        assert!(not_allowed(
            store.record_attempt(id, asset_lock_attempt(1, fee))
        ));
    }

    assert_eq!(stored(store, id).attempts.len(), 2);
}

pub fn should_refuse_a_further_attempt_past_the_attempt_limit(store: &dyn OutboxStore) {
    let id = dispatched_on_asset_lock(store, WALLET, further_probe(Attribution::Unknown), 1);
    for fee in 1..MAX_ATTEMPTS {
        let fee = UserFeeIncrease::try_from(fee).expect("a fee increase");
        store
            .record_attempt(id, asset_lock_attempt(1, fee))
            .expect("a further attempt");
    }

    let one_more = UserFeeIncrease::try_from(MAX_ATTEMPTS).expect("a fee increase");
    assert!(not_allowed(
        store.record_attempt(id, asset_lock_attempt(1, one_more))
    ));

    let record = stored(store, id);
    assert_eq!(record.attempts.len(), MAX_ATTEMPTS);
    assert_eq!(record.state, OperationState::Dispatched);
}

pub fn should_not_withdraw_a_dispatched_operation_that_took_a_further_attempt(
    store: &dyn OutboxStore,
) {
    let id = dispatched_on_asset_lock(store, WALLET, further_probe(Attribution::Unknown), 1);
    store
        .record_attempt(id, asset_lock_attempt(1, 1))
        .expect("a further attempt");

    // What the first send does when none of its own dispatches was sent:
    // it knows nothing of the other attempt's.
    assert!(not_allowed(store.withdraw(id)));

    assert_eq!(
        store
            .gate_holder(WALLET, &[out_point_gate(1)])
            .expect("holder"),
        Some((out_point_gate(1), id))
    );
}

pub fn should_mark_a_further_attempt_that_was_never_sent_as_possibly_sent_once_it_is_rebroadcast(
    store: &dyn OutboxStore,
) {
    let id = dispatched_on_asset_lock(store, WALLET, further_probe(Attribution::Unknown), 1);
    store
        .record_attempt(id, asset_lock_attempt(1, 1))
        .expect("a further attempt");
    assert_eq!(
        stored(store, id).attempts[1].dispatch,
        DispatchState::NotYet
    );

    store
        .note_rebroadcast(id, CREATED_AT + 9)
        .expect("rebroadcast");

    let record = stored(store, id);
    assert_eq!(record.attempts[1].dispatch, DispatchState::MaybeSent);
    assert_eq!(record.rebroadcasts, 1);
}

/// A dispatched operation on the asset lock outpoint numbered 1 that was
/// signed twice over it.
fn dispatched_twice(store: &dyn OutboxStore) -> OperationId {
    let id = dispatched_on_asset_lock(store, WALLET, further_probe(Attribution::Unknown), 1);
    store
        .record_attempt(id, asset_lock_attempt(1, 1))
        .expect("a further attempt");
    id
}

const ATTEMPT_FAILED_PAID: OperationState = OperationState::AttemptFailedPaid {
    height: 30,
    code: 1_005,
};

pub fn should_keep_an_operation_open_when_one_of_its_attempts_failed_paid(store: &dyn OutboxStore) {
    let id = dispatched_twice(store);

    store
        .set_outcome(id, ATTEMPT_FAILED_PAID)
        .expect("a paid failure of one attempt");
    // The same failure again changes nothing, and another one does not
    // replace it.
    store
        .set_outcome(id, ATTEMPT_FAILED_PAID)
        .expect("the same failure");
    assert!(not_allowed(store.set_outcome(
        id,
        OperationState::AttemptFailedPaid {
            height: 31,
            code: 1_005,
        }
    )));

    let record = stored(store, id);
    assert_eq!(record.state, ATTEMPT_FAILED_PAID);
    assert!(record.is_open() && !record.applied);
    assert_eq!(record.attempts.len(), 2);
    assert_eq!(store.open_operations(WALLET).expect("open"), [record]);
    let summaries = store.summaries(WALLET).expect("listed");
    assert_eq!(summaries, [OperationSummary::of(&stored(store, id))]);
    assert_eq!(
        store
            .insert(operation(WALLET, "intent", &[]))
            .expect("insert"),
        InsertOutcome::IntentHeld { by: id }
    );
    assert_eq!(
        store
            .gate_holder(WALLET, &[out_point_gate(1)])
            .expect("holder"),
        Some((out_point_gate(1), id))
    );
}

/// Proved state can show the failure of an attempt before its block is found:
/// the block gives the code then, and nothing takes it away again.
pub fn should_let_only_a_known_code_replace_the_unknown_one_of_a_failed_attempt(
    store: &dyn OutboxStore,
) {
    let without_code = |height| OperationState::AttemptFailedPaid {
        height,
        code: PAID_FAILURE_CODE_NOT_KNOWN,
    };
    let id = dispatched_twice(store);

    store
        .set_outcome(id, without_code(35))
        .expect("a paid failure of one attempt");
    assert!(not_allowed(store.set_outcome(id, without_code(36))));
    assert_eq!(stored(store, id).state, without_code(35));
    store
        .set_outcome(id, ATTEMPT_FAILED_PAID)
        .expect("the code its block gives");
    assert!(not_allowed(store.set_outcome(id, without_code(35))));

    let record = stored(store, id);
    assert_eq!(record.state, ATTEMPT_FAILED_PAID);
    assert!(record.is_open());
}

pub fn should_take_no_further_attempt_and_no_send_once_an_attempt_failed_paid(
    store: &dyn OutboxStore,
) {
    let id = dispatched_twice(store);
    store
        .set_outcome(id, ATTEMPT_FAILED_PAID)
        .expect("a paid failure of one attempt");
    let before = stored(store, id);

    assert!(not_allowed(
        store.record_attempt(id, asset_lock_attempt(1, 2))
    ));
    assert!(not_allowed(store.claim_dispatch(id, CREATED_AT + 9)));
    assert!(not_allowed(store.note_rebroadcast(id, CREATED_AT + 9)));
    // It is not closed without an outcome, and not taken for unsent.
    assert!(not_allowed(store.mark_applied(id, CREATED_AT + 9)));
    assert!(not_allowed(store.withdraw(id)));
    assert!(not_allowed(
        store.set_outcome(id, OperationState::Dispatched)
    ));
    assert_eq!(stored(store, id), before);

    // A send that was under way still notes what it proved.
    store
        .note_delivery(id, DispatchState::Admitted)
        .expect("noted");
    let after = stored(store, id);
    assert_eq!(after.attempts[1].dispatch, DispatchState::Admitted);
    assert_eq!(after.state, ATTEMPT_FAILED_PAID);
}

pub fn should_take_each_outcome_after_one_attempt_failed_paid(store: &dyn OutboxStore) {
    for outcome in [
        LANDED,
        OperationState::FailedPaid {
            height: 30,
            code: 1_005,
        },
        OperationState::CannotLand {
            reason: CannotLandReason::EffectAbsent,
        },
        OperationState::Unattributed {
            consumed_by_height: 70,
        },
    ] {
        let id = dispatched_twice(store);
        store
            .set_outcome(id, ATTEMPT_FAILED_PAID)
            .expect("a paid failure of one attempt");

        store.set_outcome(id, outcome).expect("an outcome");

        assert_eq!(stored(store, id).state, outcome);
        // Decided: the failure of one attempt says nothing more.
        assert!(not_allowed(store.set_outcome(id, ATTEMPT_FAILED_PAID)));
        store.mark_applied(id, CREATED_AT + 9).expect("closed");
        assert_eq!(
            store
                .gate_holder(WALLET, &[out_point_gate(1)])
                .expect("holder"),
            None
        );
    }
}

pub fn should_give_up_on_an_operation_one_of_whose_attempts_failed_paid(store: &dyn OutboxStore) {
    let id = dispatched_twice(store);
    store
        .set_outcome(id, ATTEMPT_FAILED_PAID)
        .expect("a paid failure of one attempt");

    store
        .abandon(WALLET, id, CREATED_AT + 9)
        .expect("abandoned");

    let record = stored(store, id);
    assert_eq!(record.state, OperationState::Abandoned);
    assert_eq!(record.closed_at, Some(CREATED_AT + 9));
    // Its outpoint can be signed over again, under the same intent.
    dispatched_twice(store);
}

pub fn should_refuse_a_paid_failure_of_one_attempt_when_there_is_no_other(store: &dyn OutboxStore) {
    let recorded = inserted(store, operation(WALLET, "recorded", &[]));
    assert!(not_allowed(
        store.set_outcome(recorded, ATTEMPT_FAILED_PAID)
    ));
    assert_eq!(stored(store, recorded).state, OperationState::Recorded);

    // The failure of the only attempt is the outcome of the operation.
    let id = dispatched_on_asset_lock(store, WALLET, further_probe(Attribution::Unknown), 1);
    assert!(not_allowed(store.set_outcome(id, ATTEMPT_FAILED_PAID)));
    assert_eq!(stored(store, id).state, OperationState::Dispatched);
}

/// One `#[test]` per test of the contract, each run through `$with_store`:
/// a function that builds an empty store and calls the test it is given
/// with it.
///
/// ```ignore
/// fn with_store(test: fn(&dyn OutboxStore)) {
///     test(&InMemoryOutboxStore::new());
/// }
/// platform_wallet::outbox_store_contract_tests!(with_store);
/// ```
#[macro_export]
macro_rules! outbox_store_contract_tests {
    ($with_store:path) => {
        $crate::outbox_store_contract_tests!(@each $with_store;
            should_refuse_a_second_open_operation_with_the_same_intent_key_and_name_its_holder,
            should_keep_an_intent_key_free_for_another_wallet,
            should_refuse_an_operation_whose_gate_another_open_operation_holds,
            should_let_exactly_one_of_two_concurrent_inserts_with_the_same_intent_key_win,
            should_release_the_intent_key_and_the_gates_when_an_operation_is_closed,
            should_withdraw_a_recorded_operation_with_its_gates,
            should_keep_the_bytes_and_the_delivery_of_an_attempt,
            should_refuse_an_attempt_whose_hash_is_not_the_hash_of_its_bytes,
            should_refuse_an_attempt_that_is_already_dispatched,
            should_keep_an_operation_a_node_admitted,
            should_keep_the_refusal_of_an_attempt_whatever_a_later_send_is_answered,
            should_take_back_the_claim_of_a_further_attempt_only_while_nothing_else_is_known_of_it,
            should_refuse_a_change_the_state_of_an_operation_does_not_allow,
            should_read_back_each_outcome_as_it_was_set,
            should_answer_not_found_for_a_write_to_a_purged_operation,
            should_purge_one_wallets_operations_and_leave_another_wallets,
            should_list_the_open_operations_of_a_wallet_oldest_first,
            should_close_an_abandoned_operation_and_release_what_it_held,
            should_abandon_only_a_dispatched_operation_of_the_wallet_named,
            should_list_every_operation_of_a_wallet_open_or_closed,
            should_hold_an_asset_lock_outpoint_gate_until_the_operation_is_closed,
            should_accept_a_further_attempt_on_a_dispatched_operation_that_allows_it,
            should_refuse_a_further_attempt_on_a_kind_that_does_not_allow_it,
            should_refuse_an_attempt_that_spends_another_outpoint_than_the_operation_holds,
            should_refuse_an_attempt_whose_bytes_are_already_recorded,
            should_refuse_a_further_attempt_past_the_attempt_limit,
            should_not_withdraw_a_dispatched_operation_that_took_a_further_attempt,
            should_mark_a_further_attempt_that_was_never_sent_as_possibly_sent_once_it_is_rebroadcast,
            should_keep_an_operation_open_when_one_of_its_attempts_failed_paid,
            should_let_only_a_known_code_replace_the_unknown_one_of_a_failed_attempt,
            should_take_no_further_attempt_and_no_send_once_an_attempt_failed_paid,
            should_take_each_outcome_after_one_attempt_failed_paid,
            should_give_up_on_an_operation_one_of_whose_attempts_failed_paid,
            should_refuse_a_paid_failure_of_one_attempt_when_there_is_no_other,
        );
    };
    (@each $with_store:path; $($test:ident,)*) => {
        $(
            #[test]
            fn $test() {
                $with_store($crate::outbox::store_contract::$test);
            }
        )*
    };
}
