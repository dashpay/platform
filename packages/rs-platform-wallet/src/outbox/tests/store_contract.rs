//! The contract of a store, run against the ones this crate has: the store
//! in memory, and the adapter over a host's rows.

use std::sync::Arc;

use crate::outbox::conformance::check_operation_row_store;
use crate::outbox::kind::Attribution;
use crate::outbox::now;
use crate::outbox::policy::ResumePolicy;
use crate::outbox::record::Attempt;
use crate::outbox::record::{LandedBy, OperationState};
use crate::outbox::row::{HostOutboxStore, MemoryRows, OperationRowStore};
use crate::outbox::store::{InMemoryOutboxStore, InsertOutcome, OutboxStore};
use crate::outbox::store::{OutboxStoreError, CLOSED_RETENTION};
use crate::outbox::store_contract::{attempt, dispatched, gate, operation, probe, stored, WALLET};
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

/// An open row whose body cannot be framed says neither its id nor what it
/// holds. The wallet's listings fail instead of showing its resources as
/// free; a closed one holds nothing and is left out; removing the wallet
/// removes the row.
#[test]
fn should_fail_the_listings_of_a_wallet_with_an_open_row_it_cannot_frame() {
    let rows = Arc::new(MemoryRows::default());
    let store = HostOutboxStore::new(Arc::clone(&rows) as Arc<dyn OperationRowStore>);
    let id = dispatched(&store, WALLET, probe(Attribution::Unknown));

    rows.truncate_body(id.0);

    assert!(matches!(
        store.gate_holder(WALLET, &[gate(1)]),
        Err(OutboxStoreError::Storage(_))
    ));
    assert!(matches!(
        store.summaries(WALLET),
        Err(OutboxStoreError::Storage(_))
    ));
    assert!(matches!(
        store.open_operations(WALLET),
        Err(OutboxStoreError::Storage(_))
    ));
    assert_eq!(store.purge_wallet(WALLET).expect("purged"), 1);
    assert_eq!(store.gate_holder(WALLET, &[gate(1)]).expect("holder"), None);
}

#[test]
fn should_leave_out_a_closed_row_it_cannot_frame() {
    let rows = Arc::new(MemoryRows::default());
    let store = HostOutboxStore::new(Arc::clone(&rows) as Arc<dyn OperationRowStore>);
    let id = dispatched(&store, WALLET, probe(Attribution::Unknown));
    store.abandon(WALLET, id, now()).expect("abandoned");

    rows.truncate_body(id.0);

    assert!(store.summaries(WALLET).expect("listed").is_empty());
    assert_eq!(store.gate_holder(WALLET, &[gate(1)]).expect("holder"), None);
}
