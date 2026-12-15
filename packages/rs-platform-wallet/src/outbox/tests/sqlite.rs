//! What only the SQLite store does: the file, its durability, and what it
//! keeps and drops across a restart. A restart is the store dropped and the
//! file opened again.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use dashcore::Network;
use tempfile::TempDir;

use super::{attempt, dispatched, gate, inserted, operation, probe, stored, CREATED_AT, WALLET};
use crate::outbox::kind::Attribution;
use crate::outbox::record::{IntentKey, LandedBy, OperationState};
use crate::outbox::sqlite_store::SqliteOutboxStore;
use crate::outbox::store::{InsertOutcome, OutboxStore, OutboxStoreError, CLOSED_RETENTION};
use crate::outbox::Outbox;
use crate::PendingOperationStore;

fn file() -> (TempDir, PathBuf) {
    let directory = tempfile::tempdir().expect("a directory");
    let path = directory.path().join("pending.sqlite");
    (directory, path)
}

fn open(path: &Path) -> SqliteOutboxStore {
    SqliteOutboxStore::open_path(path, Network::Testnet).expect("open")
}

#[test]
fn should_commit_at_synchronous_full_with_fullfsync_on() {
    let (_directory, path) = file();
    let store = open(&path);

    // 2 is FULL.
    assert_eq!(store.pragma("synchronous"), 2);
    assert_eq!(store.pragma("fullfsync"), 1);
}

#[test]
fn should_refuse_a_second_live_store_on_the_same_file() {
    let (_directory, path) = file();
    let first = open(&path);

    let second = SqliteOutboxStore::open_path(&path, Network::Testnet);

    assert!(matches!(
        second,
        Err(OutboxStoreError::AlreadyOpen { path: refused }) if refused == path
    ));
    drop(first);
    open(&path);
}

#[test]
fn should_refuse_a_file_of_another_network() {
    let (_directory, path) = file();
    drop(open(&path));

    let other = SqliteOutboxStore::open_path(&path, Network::Mainnet);

    assert!(matches!(
        other,
        Err(OutboxStoreError::WrongNetwork { found, expected })
            if found == Network::Testnet.to_string() && expected == Network::Mainnet.to_string()
    ));
    // The refusal released the file.
    open(&path);
}

#[test]
fn should_open_a_store_for_a_host_and_refuse_it_while_it_is_open() {
    let (_directory, path) = file();
    let store = PendingOperationStore::open_path(&path, Network::Testnet).expect("open");

    let second = PendingOperationStore::open_path(&path, Network::Testnet);

    assert!(second.is_err_and(|error| error.to_string().contains("already open")));
    drop(store);
}

#[test]
fn should_drop_recorded_operations_and_keep_dispatched_ones_on_reopen() {
    let (_directory, path) = file();
    let store = open(&path);
    let recorded = inserted(&store, operation(WALLET, "recorded", &[gate(2)]));
    store.record_attempt(recorded, attempt()).expect("attempt");
    let sent = dispatched(&store, WALLET, probe(Attribution::Unknown));
    drop(store);

    let store = open(&path);

    // Its dispatch was never claimed, so nothing of it left the wallet.
    assert_eq!(store.get(recorded).expect("get"), None);
    assert_eq!(store.gate_holder(WALLET, &[gate(2)]).expect("holder"), None);
    assert_eq!(stored(&store, sent).state, OperationState::Dispatched);
    assert_eq!(
        store.gate_holder(WALLET, &[gate(1)]).expect("holder"),
        Some((gate(1), sent))
    );
    assert_eq!(
        store
            .insert(operation(WALLET, "intent", &[]))
            .expect("insert"),
        InsertOutcome::IntentHeld { by: sent }
    );
}

#[test]
fn should_read_back_the_exact_bytes_and_hash_of_an_attempt_after_reopen() {
    let (_directory, path) = file();
    let store = open(&path);
    let id = dispatched(&store, WALLET, probe(Attribution::Landed { height: 42 }));
    let before = stored(&store, id);
    drop(store);

    let after = stored(&open(&path), id);

    assert_eq!(after, before);
    assert_eq!(after.attempts[0].bytes, attempt().bytes);
    assert_eq!(after.attempts[0].hash, attempt().hash);
}

#[test]
fn should_drop_closed_operations_past_the_retention_on_open() {
    let (_directory, path) = file();
    let closed_at = CREATED_AT + 60;
    let store = open(&path);
    let id = dispatched(&store, WALLET, probe(Attribution::Unknown));
    store
        .set_outcome(
            id,
            OperationState::Landed {
                height: 9,
                by: LandedBy::Hash,
            },
        )
        .expect("outcome");
    store.mark_applied(id, closed_at).expect("applied");
    drop(store);

    let retention = CLOSED_RETENTION.as_secs();
    let within = SqliteOutboxStore::open_path_at(&path, Network::Testnet, closed_at + retention)
        .expect("open");
    assert!(stored(&within, id).applied);
    drop(within);

    let past = SqliteOutboxStore::open_path_at(&path, Network::Testnet, closed_at + retention + 1)
        .expect("open");
    assert_eq!(past.get(id).expect("get"), None);
}

#[test]
fn should_keep_an_unreadable_rows_intent_key_and_gates_held() {
    let (_directory, path) = file();
    let store = open(&path);
    let id = dispatched(&store, WALLET, probe(Attribution::Unknown));
    store.make_unreadable(id);
    drop(store);

    let store = open(&path);

    // Not an operation this build can resolve, change or withdraw.
    assert!(store.open_operations(WALLET).expect("open").is_empty());
    let unreadable = |result: Result<(), OutboxStoreError>| {
        matches!(result, Err(OutboxStoreError::Unreadable(_)))
    };
    assert!(unreadable(store.get(id).map(|_| ())));
    assert!(unreadable(store.withdraw(id)));
    assert!(unreadable(store.mark_applied(id, CREATED_AT)));
    // And still in the way of what it would collide with.
    assert_eq!(
        store
            .insert(operation(WALLET, "intent", &[]))
            .expect("insert"),
        InsertOutcome::IntentHeld { by: id }
    );
    assert_eq!(
        store
            .insert(operation(WALLET, "another", &[gate(1)]))
            .expect("insert"),
        InsertOutcome::GateHeld {
            gate: gate(1),
            by: id
        }
    );
    // Removing the wallet removes it.
    assert_eq!(store.purge_wallet(WALLET).expect("purge"), 1);
    assert_eq!(store.gate_holder(WALLET, &[gate(1)]).expect("holder"), None);
}

#[test]
fn should_take_a_gate_named_twice_once() {
    let (_directory, path) = file();
    let store = Arc::new(open(&path));
    let outbox = Outbox::new(store.clone());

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

#[test]
fn should_not_read_an_attempt_whose_bytes_are_not_the_ones_its_hash_names() {
    let (_directory, path) = file();
    let store = open(&path);
    let id = dispatched(&store, WALLET, probe(Attribution::Unknown));
    let mut altered = attempt().bytes;
    *altered.last_mut().expect("bytes") ^= 1;
    store.replace_attempt_bytes(id, &altered);

    // Not an operation to resolve from other bytes, and still in the way.
    assert!(matches!(
        store.get(id),
        Err(OutboxStoreError::Unreadable(unreadable)) if unreadable == id
    ));
    assert!(store.open_operations(WALLET).expect("open").is_empty());
    assert_eq!(
        store.gate_holder(WALLET, &[gate(1)]).expect("holder"),
        Some((gate(1), id))
    );
}

#[cfg(unix)]
#[test]
fn should_create_the_file_for_its_owner_alone() {
    use std::os::unix::fs::PermissionsExt;

    let (_directory, path) = file();
    let _store = open(&path);

    let mode = std::fs::metadata(&path)
        .expect("the file")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn should_refuse_a_database_of_something_else_and_leave_it_as_it_was() {
    let (_directory, path) = file();
    let other = rusqlite::Connection::open(&path).expect("open");
    other
        .execute_batch("CREATE TABLE notes (body TEXT)")
        .expect("create");
    drop(other);

    let refused = SqliteOutboxStore::open_path(&path, Network::Testnet);

    assert!(
        matches!(&refused, Err(OutboxStoreError::Storage(why)) if why.contains("something else")),
        "{:?}",
        refused.as_ref().err()
    );
    let other = rusqlite::Connection::open(&path).expect("open");
    let tables: Vec<String> = other
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
        .expect("prepare")
        .query_map([], |row| row.get(0))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows");
    assert_eq!(tables, vec!["notes".to_string()]);
    let journal: String = other
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .expect("pragma");
    assert_eq!(journal, "delete");
}
