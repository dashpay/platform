//! The contract of a store, run against the one this crate has.

use crate::outbox::store::{InMemoryOutboxStore, OutboxStore};

fn with_store(test: fn(&dyn OutboxStore)) {
    test(&InMemoryOutboxStore::new());
}

crate::outbox_store_contract_tests!(with_store);
