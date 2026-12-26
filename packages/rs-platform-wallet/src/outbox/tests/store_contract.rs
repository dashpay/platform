//! The contract of a store, run against the ones this crate has: the store
//! in memory, and the adapter over a host's rows.

use std::sync::Arc;

use crate::outbox::conformance::check_operation_row_store;
use crate::outbox::kind::Attribution;
use crate::outbox::now;
use crate::outbox::policy::ResumePolicy;
use crate::outbox::record::{Attempt, DispatchState, LandedBy, OperationState};
use crate::outbox::row::{HostOutboxStore, MemoryRows, OperationRow, OperationRowStore};
use crate::outbox::store::{InMemoryOutboxStore, InsertOutcome, OutboxStore};
use crate::outbox::store::{OutboxStoreError, CLOSED_RETENTION};
use crate::outbox::store_contract::{
    asset_lock_attempt, attempt, dispatched, dispatched_on_asset_lock, further_probe, gate,
    operation, out_point, out_point_gate, probe, stored, OTHER_WALLET, WALLET,
};
use crate::outbox::view::{PendingOperationInfo, PendingOperationStatus};

mod in_memory {
    use super::*;

    fn with_store(test: fn(&dyn OutboxStore)) {
        test(&InMemoryOutboxStore::new());
    }

    crate::outbox_store_contract_tests!(with_store);
}

mod host_rows {
    use super::*;

    fn with_store(test: fn(&dyn OutboxStore)) {
        test(&HostOutboxStore::new(Arc::new(MemoryRows::default())));
    }

    crate::outbox_store_contract_tests!(with_store);
}

/// The check a host runs against its own rows passes over rows that behave
/// as the contract says.
#[test]
fn should_pass_the_host_check_over_rows_kept_as_the_contract_says() {
    check_operation_row_store(Arc::new(MemoryRows::default())).expect("the rows conform");
}

/// A caller that is not the engine hands gates in any order and more than
/// once. The adapter stores each once, in one order, as the engine would
/// have handed them.
#[test]
fn should_store_each_gate_once_and_in_order_for_a_caller_that_is_not_the_engine() {
    let rows = Arc::new(MemoryRows::default());
    let store = HostOutboxStore::new(Arc::clone(&rows) as Arc<dyn OperationRowStore>);

    let InsertOutcome::Inserted(id) = store
        .insert(operation(WALLET, "intent", &[gate(2), gate(1), gate(2)]))
        .expect("insert")
    else {
        panic!("a free operation was refused");
    };

    assert_eq!(stored(&store, id).gates, vec![gate(1), gate(2)]);
    let held = rows.snapshot_rows();
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].gate_keys.len(), 2);
    assert!(held[0].gate_keys[0] != held[0].gate_keys[1]);
}

/// A split transaction's witness is part of what is sent again, so the rows
/// hand it back byte for byte, and a missing one stays missing.
#[test]
fn should_keep_the_witness_of_an_attempt_in_the_rows() {
    for witness in [Some(vec![0, 255, 7]), Some(Vec::new()), None] {
        let store = HostOutboxStore::new(Arc::new(MemoryRows::default()));
        let InsertOutcome::Inserted(id) = store
            .insert(operation(WALLET, "intent", &[gate(1)]))
            .expect("insert")
        else {
            panic!("a free operation was refused");
        };
        let sent = Attempt {
            witness: witness.clone(),
            ..attempt()
        };
        store.record_attempt(id, sent.clone()).expect("recorded");

        assert_eq!(stored(&store, id).attempts, vec![sent]);
    }
}

/// The rows outlive the process, so a store opened over them cleans up as
/// the contract says: a closed row past its keep time goes, a recent one
/// stays.
#[test]
fn should_drop_closed_rows_past_their_keep_time_when_the_rows_are_opened() {
    let rows = Arc::new(MemoryRows::default());
    let closed_at = |at: u64| {
        let store = HostOutboxStore::new(Arc::clone(&rows) as Arc<dyn OperationRowStore>);
        let id = dispatched(&store, WALLET, probe(Attribution::Unknown));
        store
            .set_outcome(
                id,
                OperationState::Landed {
                    height: 7,
                    by: LandedBy::Hash,
                },
            )
            .expect("outcome");
        store.mark_applied(id, at).expect("closed");
        id
    };
    let long_ago = closed_at(now() - CLOSED_RETENTION.as_secs() - 1);
    let recent = closed_at(now() - 60);

    let reopened = HostOutboxStore::new(Arc::clone(&rows) as Arc<dyn OperationRowStore>);
    let kept: Vec<_> = reopened
        .summaries(WALLET)
        .expect("listed")
        .iter()
        .map(|summary| summary.id)
        .collect();

    assert_eq!(kept, vec![recent]);
    assert!(matches!(reopened.get(long_ago), Ok(None)));
}

/// An attempt whose bytes no longer hash to the hash stored with them makes
/// the row one this build cannot read: it is not handed out as a record,
/// and while open it still holds its intent key.
#[test]
fn should_answer_unreadable_for_a_row_whose_attempt_does_not_hash_to_its_bytes() {
    let rows = Arc::new(MemoryRows::default());
    let store = HostOutboxStore::new(Arc::clone(&rows) as Arc<dyn OperationRowStore>);
    let id = dispatched(&store, WALLET, probe(Attribution::Unknown));

    rows.damage_attempt(id.0);

    assert!(matches!(store.get(id), Err(OutboxStoreError::Unreadable(damaged)) if damaged == id));
    assert!(store.open_operations(WALLET).expect("listed").is_empty());
    let summaries = store.summaries(WALLET).expect("listed");
    assert_eq!(summaries.len(), 1);
    assert!(!summaries[0].readable && summaries[0].open);
    // What a host is shown: not an operation the wallet is still resolving.
    let shown = PendingOperationInfo::of(&summaries[0], &ResumePolicy::DEFAULT);
    assert_eq!(shown.status, PendingOperationStatus::Unreadable);
    assert!(shown.can_abandon && !shown.is_stalled);
    assert!(matches!(
        store.insert(operation(WALLET, "intent", &[gate(2)])),
        Ok(InsertOutcome::IntentHeld { by }) if by == id
    ));
}

/// A row a later build wrote in a layout this build has no decoder for
/// holds its own intent key and gates and no more: the wallet's other
/// operations are recorded, and the row is listed as one the user can give
/// up on.
#[test]
fn should_keep_recording_beside_an_open_row_of_a_version_it_does_not_read() {
    let rows = Arc::new(MemoryRows::default());
    let store = HostOutboxStore::new(Arc::clone(&rows) as Arc<dyn OperationRowStore>);
    let id = dispatched(&store, WALLET, probe(Attribution::Unknown));

    rows.set_unknown_version(id.0);

    assert!(matches!(store.get(id), Err(OutboxStoreError::Unreadable(unread)) if unread == id));
    assert!(store.open_operations(WALLET).expect("listed").is_empty());
    let summaries = store.summaries(WALLET).expect("listed");
    assert_eq!(summaries.len(), 1);
    assert_eq!((summaries[0].id, summaries[0].wallet_id), (id, WALLET));
    assert!(summaries[0].open && !summaries[0].readable);
    let shown = PendingOperationInfo::of(&summaries[0], &ResumePolicy::DEFAULT);
    assert_eq!(shown.status, PendingOperationStatus::Unreadable);
    assert!(shown.is_open && shown.can_abandon && !shown.is_stalled);

    // Its own intent key and its own gate are still held, by the host's
    // plain fields.
    assert!(matches!(
        store.insert(operation(WALLET, "intent", &[gate(2)])),
        Ok(InsertOutcome::IntentHeld { by }) if by == id
    ));
    assert!(matches!(
        store.insert(operation(WALLET, "other", &[gate(1)])),
        Ok(InsertOutcome::GateHeld { by, .. }) if by == id
    ));
    // Anything else of the wallet is recorded, and listed after it.
    let InsertOutcome::Inserted(other) = store
        .insert(operation(WALLET, "other", &[gate(2)]))
        .expect("insert")
    else {
        panic!("an operation that collides with nothing was refused");
    };
    let listed: Vec<_> = store
        .summaries(WALLET)
        .expect("listed")
        .iter()
        .map(|summary| summary.id)
        .collect();
    assert_eq!(listed, vec![id, other]);
}

/// The gates of a row whose body does not decode are known to the host
/// alone, so a question about a gate no readable operation holds is
/// refused, naming that row, rather than answered as free.
#[test]
fn should_refuse_a_gate_question_beside_an_open_row_it_cannot_decode() {
    let rows = Arc::new(MemoryRows::default());
    let store = HostOutboxStore::new(Arc::clone(&rows) as Arc<dyn OperationRowStore>);
    let id = dispatched(&store, WALLET, probe(Attribution::Unknown));
    let InsertOutcome::Inserted(readable) = store
        .insert(operation(WALLET, "other", &[gate(5)]))
        .expect("insert")
    else {
        panic!("an operation that collides with nothing was refused");
    };

    rows.set_unknown_version(id.0);

    // A gate a readable operation holds is answered with its real holder.
    assert_eq!(
        store.gate_holder(WALLET, &[gate(5)]).expect("holder"),
        Some((gate(5), readable))
    );
    assert!(matches!(
        store.gate_holder(WALLET, &[gate(9), gate(1)]),
        Err(OutboxStoreError::Unreadable(unread)) if unread == id
    ));
    assert_eq!(store.gate_holder(WALLET, &[]).expect("holder"), None);
    assert_eq!(
        store.gate_holder(OTHER_WALLET, &[gate(1)]).expect("holder"),
        None
    );
}

/// Giving up on a row whose body does not decode removes it: there is no
/// layout to write it back closed in. What it held is free afterwards.
#[test]
fn should_remove_an_open_row_it_cannot_decode_when_it_is_abandoned() {
    let rows = Arc::new(MemoryRows::default());
    let store = HostOutboxStore::new(Arc::clone(&rows) as Arc<dyn OperationRowStore>);
    let id = dispatched(&store, WALLET, probe(Attribution::Unknown));
    let closed = dispatched(&store, OTHER_WALLET, probe(Attribution::Unknown));
    store.abandon(OTHER_WALLET, closed, now()).expect("closed");

    rows.set_unknown_version(id.0);
    rows.set_unknown_version(closed.0);

    // Another wallet's, and one that is already closed, are left alone.
    assert!(matches!(
        store.abandon(OTHER_WALLET, id, now()),
        Err(OutboxStoreError::NotFound(_))
    ));
    assert!(matches!(
        store.abandon(OTHER_WALLET, closed, now()),
        Err(OutboxStoreError::Unreadable(_))
    ));
    assert_eq!(rows.snapshot_rows().len(), 2);

    store.abandon(WALLET, id, now()).expect("abandoned");

    assert!(store.summaries(WALLET).expect("listed").is_empty());
    assert_eq!(store.gate_holder(WALLET, &[gate(1)]).expect("holder"), None);
    assert!(matches!(
        store.insert(operation(WALLET, "intent", &[gate(1)])),
        Ok(InsertOutcome::Inserted(_))
    ));
    assert!(matches!(
        store.abandon(WALLET, id, now()),
        Err(OutboxStoreError::NotFound(_))
    ));
}

/// A damaged body can name another row, or another wallet, in its header.
/// The header is believed only when the host's row under that id holds the
/// same body, so the row it names is never listed or abandoned in its
/// place: the damaged row is one that cannot be named.
#[test]
fn should_not_name_a_row_by_a_header_that_names_another_row_or_wallet() {
    for names_another_wallet in [false, true] {
        let rows = Arc::new(MemoryRows::default());
        let store = HostOutboxStore::new(Arc::clone(&rows) as Arc<dyn OperationRowStore>);
        let damaged = dispatched(&store, WALLET, probe(Attribution::Unknown));
        let InsertOutcome::Inserted(other) = store
            .insert(operation(WALLET, "other", &[gate(5)]))
            .expect("insert")
        else {
            panic!("an operation that collides with nothing was refused");
        };

        rows.damage_body(damaged.0, |body| {
            body[0] = 200;
            if names_another_wallet {
                body[17..49].copy_from_slice(&OTHER_WALLET);
            } else {
                body[1..17].copy_from_slice(&other.0);
            }
        });

        assert!(matches!(
            store.summaries(WALLET),
            Err(OutboxStoreError::Storage(_))
        ));
        assert!(matches!(
            store.gate_holder(WALLET, &[gate(9)]),
            Err(OutboxStoreError::Storage(_))
        ));
        // Neither the damaged row nor the one its header names is taken.
        assert!(store.abandon(WALLET, damaged, now()).is_err());
        assert!(store.abandon(OTHER_WALLET, damaged, now()).is_err());
        assert_eq!(rows.snapshot_rows().len(), 2);
        assert_eq!(stored(&store, other).state, OperationState::Recorded);
    }
}

/// An open row whose body is too short to say which row it is cannot be
/// listed or given up on. It still holds only its own intent key and gates
/// for an insert; the list and a question about a gate fail instead of
/// leaving it out; removing the wallet removes the row.
#[test]
fn should_keep_recording_beside_an_open_row_whose_body_names_no_row() {
    let rows = Arc::new(MemoryRows::default());
    let store = HostOutboxStore::new(Arc::clone(&rows) as Arc<dyn OperationRowStore>);
    let id = dispatched(&store, WALLET, probe(Attribution::Unknown));

    rows.truncate_body(id.0);

    assert!(matches!(
        store.summaries(WALLET),
        Err(OutboxStoreError::Storage(_))
    ));
    assert!(store.open_operations(WALLET).expect("listed").is_empty());
    assert!(matches!(
        store.gate_holder(WALLET, &[gate(1)]),
        Err(OutboxStoreError::Storage(_))
    ));
    assert!(matches!(
        store.abandon(WALLET, id, now()),
        Err(OutboxStoreError::Unreadable(_))
    ));
    assert!(matches!(
        store.insert(operation(WALLET, "intent", &[gate(2)])),
        Ok(InsertOutcome::IntentHeld { by }) if by == id
    ));
    assert!(matches!(
        store.insert(operation(WALLET, "other", &[gate(2)])),
        Ok(InsertOutcome::Inserted(_))
    ));
    assert_eq!(store.purge_wallet(WALLET).expect("purged"), 2);
    assert_eq!(store.gate_holder(WALLET, &[gate(1)]).expect("holder"), None);
}

#[test]
fn should_leave_out_a_closed_row_it_cannot_decode() {
    let rows = Arc::new(MemoryRows::default());
    let store = HostOutboxStore::new(Arc::clone(&rows) as Arc<dyn OperationRowStore>);
    let id = dispatched(&store, WALLET, probe(Attribution::Unknown));
    store.abandon(WALLET, id, now()).expect("abandoned");

    rows.truncate_body(id.0);

    assert!(store.summaries(WALLET).expect("listed").is_empty());
    assert_eq!(store.gate_holder(WALLET, &[gate(1)]).expect("holder"), None);
}

/// The key a host keeps for the gate on the asset lock outpoint numbered
/// `n`: the gate's tag, then its 36 bytes.
fn out_point_gate_key(n: u8) -> Vec<u8> {
    let mut key = vec![2];
    key.extend_from_slice(&<[u8; 36]>::from(out_point(n)));
    key
}

/// An outpoint gate is one more tag in the gate list, and a further attempt
/// one more entry in the attempt list, so the body's layout is the one
/// version 3 has, the host's row needs no new field, and a store opened
/// over the rows after a restart reads the record back whole, still holding
/// its outpoint.
#[test]
fn should_keep_the_body_at_version_3_after_a_further_attempt_and_read_it_back_after_a_restart() {
    let rows = Arc::new(MemoryRows::default());
    let store = HostOutboxStore::new(Arc::clone(&rows) as Arc<dyn OperationRowStore>);
    let id = dispatched_on_asset_lock(&store, WALLET, further_probe(Attribution::Unknown), 1);
    store
        .record_attempt(id, asset_lock_attempt(1, 1))
        .expect("a further attempt");

    let held = rows.snapshot_rows();
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].body[0], 3);
    assert_eq!(held[0].gate_keys, vec![out_point_gate_key(1)]);

    let reopened = HostOutboxStore::new(Arc::new(rows.snapshot()));
    let record = stored(&reopened, id);
    assert_eq!(record, stored(&store, id));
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
    assert_eq!(
        reopened
            .insert(operation(WALLET, "another intent", &[out_point_gate(1)]))
            .expect("insert"),
        InsertOutcome::GateHeld {
            gate: out_point_gate(1),
            by: id
        }
    );
}

/// The paid failure of one attempt is one more state tag with the height
/// and the detail the layout has, so the body stays one of version 3 and the
/// host's row needs no new field. A store opened over the rows after a
/// restart reads the state back, and still refuses to send.
#[test]
fn should_keep_the_body_at_version_3_when_an_attempt_failed_paid_and_read_it_back_after_a_restart()
{
    let failed = OperationState::AttemptFailedPaid {
        height: 30,
        code: 1_005,
    };
    let rows = Arc::new(MemoryRows::default());
    let store = HostOutboxStore::new(Arc::clone(&rows) as Arc<dyn OperationRowStore>);
    let id = dispatched_on_asset_lock(&store, WALLET, further_probe(Attribution::Unknown), 1);
    store
        .record_attempt(id, asset_lock_attempt(1, 1))
        .expect("a further attempt");
    let before = rows.snapshot_rows().remove(0);

    store.set_outcome(id, failed).expect("a paid failure");

    let after = rows.snapshot_rows().remove(0);
    assert_eq!(after.body[0], 3);
    // The state's height and detail are present now, eight bytes each;
    // nothing else of the row changed.
    assert_eq!(after.body.len(), before.body.len() + 16);
    assert_eq!(
        OperationRow {
            body: before.body.clone(),
            ..after
        },
        before
    );

    let reopened = HostOutboxStore::new(Arc::new(rows.snapshot()));
    let record = stored(&reopened, id);
    assert_eq!(record, stored(&store, id));
    assert_eq!(record.state, failed);
    assert!(matches!(
        reopened.note_rebroadcast(id, now()),
        Err(OutboxStoreError::NotAllowed { .. })
    ));
}

/// A row that holds a resource this build has no name for (a later build
/// wrote it; to a build from before the outpoint gate, a row that holds an
/// outpoint is one) decodes, and is not read: it is listed as unreadable
/// and can be given up on. What it holds stays the host's to compare, by
/// the gate keys as they were stored.
#[test]
fn should_not_read_a_row_whose_gate_kind_it_does_not_know_and_leave_its_gate_keys_to_the_host() {
    let rows = Arc::new(MemoryRows::default());
    let store = HostOutboxStore::new(Arc::clone(&rows) as Arc<dyn OperationRowStore>);
    let id = dispatched_on_asset_lock(&store, WALLET, probe(Attribution::Unknown), 1);

    rows.set_unknown_gate_kind(id.0);

    assert!(matches!(store.get(id), Err(OutboxStoreError::Unreadable(unread)) if unread == id));
    assert!(store.open_operations(WALLET).expect("listed").is_empty());
    let summaries = store.summaries(WALLET).expect("listed");
    assert_eq!(summaries.len(), 1);
    assert!(summaries[0].open && !summaries[0].readable);
    assert_eq!(summaries[0].kind, Some(probe(Attribution::Unknown)));
    let shown = PendingOperationInfo::of(&summaries[0], &ResumePolicy::DEFAULT);
    assert_eq!(shown.status, PendingOperationStatus::Unreadable);
    assert!(shown.is_open && shown.can_abandon && !shown.is_stalled);

    // The host still holds the key as it was stored, and the intent key.
    let mut unknown_key = out_point_gate_key(1);
    unknown_key[0] = 200;
    assert_eq!(rows.snapshot_rows()[0].gate_keys, vec![unknown_key]);
    assert!(matches!(
        store.insert(operation(WALLET, "intent", &[gate(2)])),
        Ok(InsertOutcome::IntentHeld { by }) if by == id
    ));
    // A resource of another kind is another resource: a gate this build
    // knows is not held by it.
    assert_eq!(
        store
            .gate_holder(WALLET, &[out_point_gate(1)])
            .expect("holder"),
        None
    );

    store.abandon(WALLET, id, now()).expect("given up on");

    let held = rows.snapshot_rows();
    assert!(!held[0].is_open && held[0].gate_keys.is_empty());
    assert!(matches!(
        store.insert(operation(WALLET, "intent", &[gate(2)])),
        Ok(InsertOutcome::Inserted(_))
    ));
}

/// A row in a state this build has no name for (a later build wrote it)
/// decodes, and is not read: the resume loop does not look at it, it is
/// listed as unreadable, it still holds what it reserved, and giving up on
/// it closes it.
#[test]
fn should_list_a_row_whose_state_this_build_does_not_know_as_unreadable() {
    let rows = Arc::new(MemoryRows::default());
    let store = HostOutboxStore::new(Arc::clone(&rows) as Arc<dyn OperationRowStore>);
    let id = dispatched_on_asset_lock(&store, WALLET, further_probe(Attribution::Unknown), 1);
    store
        .record_attempt(id, asset_lock_attempt(1, 1))
        .expect("a further attempt");

    rows.set_state_tag(id.0, 200);

    assert!(matches!(store.get(id), Err(OutboxStoreError::Unreadable(unread)) if unread == id));
    assert!(store.open_operations(WALLET).expect("listed").is_empty());
    // Nothing is recorded of it, and it is not withdrawn.
    assert!(matches!(
        store.note_rebroadcast(id, now()),
        Err(OutboxStoreError::Unreadable(unread)) if unread == id
    ));
    assert!(matches!(
        store.withdraw(id),
        Err(OutboxStoreError::Unreadable(unread)) if unread == id
    ));
    let summaries = store.summaries(WALLET).expect("listed");
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].state, None);
    let shown = PendingOperationInfo::of(&summaries[0], &ResumePolicy::DEFAULT);
    assert_eq!(shown.status, PendingOperationStatus::Unreadable);
    assert!(shown.is_open && shown.can_abandon && !shown.is_stalled);
    assert!(matches!(
        store.insert(operation(WALLET, "intent", &[gate(2)])),
        Ok(InsertOutcome::IntentHeld { by }) if by == id
    ));
    assert!(matches!(
        store.insert(operation(WALLET, "other", &[out_point_gate(1)])),
        Ok(InsertOutcome::GateHeld { by, .. }) if by == id
    ));

    store.abandon(WALLET, id, now()).expect("abandoned");

    assert_eq!(
        store
            .gate_holder(WALLET, &[out_point_gate(1)])
            .expect("holder"),
        None
    );
    let closed = &store.summaries(WALLET).expect("listed")[0];
    assert!(!closed.open && closed.closed_at.is_some());
    assert_eq!(closed.state, Some(OperationState::Abandoned));
}
