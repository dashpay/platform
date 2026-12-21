//! The contract of a store, run against the ones this crate has: the store
//! in memory, and the adapter over a host's rows.

use std::sync::Arc;

use crate::outbox::conformance::check_operation_row_store;
use crate::outbox::record::Attempt;
use crate::outbox::row::{HostOutboxStore, MemoryRows, OperationRowStore};
use crate::outbox::store::{InMemoryOutboxStore, InsertOutcome, OutboxStore};
use crate::outbox::store_contract::{attempt, gate, operation, stored, WALLET};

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
