//! The pending operation store of the wallet database: the contract every
//! store keeps, and what only this one does (the database, its durability,
//! and what it keeps and drops across a restart). A restart is the persister
//! dropped and the database opened again.

use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use dpp::identity::KeyType;
use dpp::state_transition::split_form::RawStateTransition;
use dpp::version::{FeatureVersionBounds, PlatformVersion};
use platform_wallet::outbox::kind::Attribution;
use platform_wallet::outbox::record::{LandedBy, OperationId, OperationState};
use platform_wallet::outbox::store::{
    InsertOutcome, OutboxStore, OutboxStoreError, CLOSED_RETENTION,
};
use platform_wallet::outbox::store_contract::{
    asset_lock_attempt, attempt, dispatched, dispatched_on_asset_lock, further_probe, gate,
    inserted, operation, out_point_gate, probe, stored, transition, CREATED_AT, OTHER_WALLET,
    WALLET,
};
use platform_wallet_storage::{SqliteOutboxStore, SqlitePersister, SqlitePersisterConfig};
use rusqlite::params;

use crate::common::{ensure_wallet_meta, fresh_persister, fresh_recovery_persister};

const LANDED: OperationState = OperationState::Landed {
    height: 9,
    by: LandedBy::Hash,
};

fn with_store(test: fn(&dyn OutboxStore)) {
    let (persister, _directory, _path) = fresh_persister();
    test(&*persister.pending_operation_store().expect("the store"));
}

mod contract {
    use super::with_store;

    platform_wallet::outbox_store_contract_tests!(with_store);
}

fn store_of(persister: &SqlitePersister) -> Arc<SqliteOutboxStore> {
    persister.pending_operation_store().expect("the store")
}

/// The persister of the database at `path`, opened again.
fn reopened(path: &Path) -> SqlitePersister {
    SqlitePersister::open(SqlitePersisterConfig::new(path)).expect("open again")
}

fn pragma(persister: &SqlitePersister, name: &str) -> i64 {
    persister
        .lock_conn_for_test()
        .pragma_query_value(None, name, |row| row.get(0))
        .expect("read pragma")
}

fn rows(persister: &SqlitePersister, table: &str) -> i64 {
    persister
        .lock_conn_for_test()
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .expect("count")
}

#[test]
fn should_leave_the_persisters_durability_setting_as_it_was_after_a_write() {
    let (persister, _directory, _path) = fresh_persister();
    let store = store_of(&persister);

    dispatched(&*store, WALLET, probe(Attribution::Unknown));

    // 1 is NORMAL, the persister's default; the write itself ran at EXTRA
    // with fullfsync on (`sqlite::outbox`'s own tests read that).
    assert_eq!(pragma(&persister, "synchronous"), 1);
    assert_eq!(pragma(&persister, "fullfsync"), 0);
    // A checkpoint on this connection, its close included, stays synced
    // through to the drive.
    assert_eq!(pragma(&persister, "checkpoint_fullfsync"), 1);
}

#[test]
fn should_hand_out_one_store_and_keep_what_is_being_signed_when_asked_again() {
    let (persister, _directory, _path) = fresh_persister();
    let store = store_of(&persister);
    let recorded = inserted(&*store, operation(WALLET, "recorded", &[gate(2)]));

    let again = store_of(&persister);

    assert!(Arc::ptr_eq(&store, &again));
    assert_eq!(stored(&*again, recorded).state, OperationState::Recorded);
}

#[test]
fn should_drop_recorded_operations_and_keep_dispatched_ones_on_reopen() {
    let (persister, _directory, path) = fresh_persister();
    let store = store_of(&persister);
    let recorded = inserted(&*store, operation(WALLET, "recorded", &[gate(2)]));
    store.record_attempt(recorded, attempt()).expect("attempt");
    let sent = dispatched(&*store, WALLET, probe(Attribution::Unknown));
    drop((store, persister));

    let persister = reopened(&path);
    let store = store_of(&persister);

    // Its dispatch was never claimed, so nothing of it left the wallet.
    assert_eq!(store.get(recorded).expect("get"), None);
    assert_eq!(store.gate_holder(WALLET, &[gate(2)]).expect("holder"), None);
    assert_eq!(stored(&*store, sent).state, OperationState::Dispatched);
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
    let (persister, _directory, path) = fresh_persister();
    let store = store_of(&persister);
    let id = dispatched(&*store, WALLET, probe(Attribution::Landed { height: 42 }));
    let before = stored(&*store, id);
    drop((store, persister));

    let persister = reopened(&path);
    let after = stored(&*store_of(&persister), id);

    assert_eq!(after, before);
    assert_eq!(after.attempts[0].bytes, attempt().bytes);
    assert_eq!(after.attempts[0].hash, attempt().hash);
}

#[test]
fn should_drop_closed_operations_past_the_retention_on_reopen() {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("the time")
        .as_secs();
    let (persister, _directory, path) = fresh_persister();
    let store = store_of(&persister);
    let close = |wallet_id, closed_at| {
        let id = dispatched(&*store, wallet_id, probe(Attribution::Unknown));
        store.set_outcome(id, LANDED).expect("outcome");
        store.mark_applied(id, closed_at).expect("applied");
        id
    };
    let recent = close(WALLET, now - CLOSED_RETENTION.as_secs() + 3600);
    let old = close(OTHER_WALLET, now - CLOSED_RETENTION.as_secs() - 3600);
    drop((store, persister));

    let persister = reopened(&path);
    let store = store_of(&persister);

    assert!(stored(&*store, recent).applied);
    assert_eq!(store.get(old).expect("get"), None);
    assert_eq!(rows(&persister, "outbox_attempts"), 1);
}

#[test]
fn should_keep_an_unreadable_rows_intent_key_and_gates_held() {
    let (persister, _directory, path) = fresh_persister();
    let store = store_of(&persister);
    let id = dispatched(&*store, WALLET, probe(Attribution::Unknown));
    // A kind no build knows, as a newer build's row reads to this one.
    persister
        .lock_conn_for_test()
        .execute(
            "UPDATE outbox_operations SET kind = 65535 WHERE op_id = ?1",
            params![id.0.as_slice()],
        )
        .expect("update kind");
    drop((store, persister));

    let persister = reopened(&path);
    let store = store_of(&persister);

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
fn should_list_and_give_up_on_a_row_this_build_cannot_read() {
    let (persister, _directory, _path) = fresh_persister();
    let store = store_of(&persister);
    let id = dispatched(&*store, WALLET, probe(Attribution::Unknown));
    persister
        .lock_conn_for_test()
        .execute(
            "UPDATE outbox_operations SET kind = 65535 WHERE op_id = ?1",
            params![id.0.as_slice()],
        )
        .expect("update kind");

    // Listed by its plain columns.
    let listed = store.summaries(WALLET).expect("listed");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, id);
    assert!(!listed[0].readable && listed[0].open);
    assert_eq!((listed[0].kind_tag, &listed[0].kind), (u16::MAX, &None));
    assert_eq!(listed[0].state, Some(OperationState::Dispatched));

    // Given up on, it holds nothing; a second time there is nothing open.
    assert!(matches!(
        store.abandon(OTHER_WALLET, id, CREATED_AT + 9),
        Err(OutboxStoreError::NotFound(_))
    ));
    store
        .abandon(WALLET, id, CREATED_AT + 9)
        .expect("abandoned");
    let listed = store.summaries(WALLET).expect("listed");
    assert!(!listed[0].open);
    assert_eq!(listed[0].state, Some(OperationState::Abandoned));
    assert_eq!(listed[0].closed_at, Some(CREATED_AT + 9));
    assert_eq!(store.gate_holder(WALLET, &[gate(1)]).expect("holder"), None);
    assert!(matches!(
        store
            .insert(operation(WALLET, "intent", &[gate(1)]))
            .expect("insert"),
        InsertOutcome::Inserted(_)
    ));
    assert!(matches!(
        store.abandon(WALLET, id, CREATED_AT + 10),
        Err(OutboxStoreError::Unreadable(_))
    ));
}

/// A dispatched operation that was signed twice over one asset lock.
fn dispatched_twice(store: &dyn OutboxStore) -> OperationId {
    let id = dispatched_on_asset_lock(store, WALLET, further_probe(Attribution::Unknown), 1);
    store
        .record_attempt(id, asset_lock_attempt(1, 1))
        .expect("a further attempt");
    id
}

/// A state a later build wrote is one more value in the columns the table
/// has: the row is listed as one this build cannot read, still holds its
/// gate, is not dropped when the database is opened again, and can be given
/// up on.
#[test]
fn should_list_and_give_up_on_a_row_whose_state_this_build_does_not_know() {
    let (persister, _directory, path) = fresh_persister();
    let id = dispatched_twice(&*store_of(&persister));
    persister
        .lock_conn_for_test()
        .execute(
            "UPDATE outbox_operations SET state = 200, state_height = 30, state_detail = 1005 \
             WHERE op_id = ?1",
            params![id.0.as_slice()],
        )
        .expect("update state");
    drop(persister);

    let persister = reopened(&path);
    let store = store_of(&persister);
    assert!(matches!(
        store.get(id),
        Err(OutboxStoreError::Unreadable(unread)) if unread == id
    ));
    assert!(store.open_operations(WALLET).expect("open").is_empty());
    let listed = store.summaries(WALLET).expect("listed");
    assert_eq!((listed.len(), listed[0].id), (1, id));
    assert!(!listed[0].readable && listed[0].open);
    assert_eq!(listed[0].state, None);
    assert_eq!(
        store
            .gate_holder(WALLET, &[out_point_gate(1)])
            .expect("holder"),
        Some((out_point_gate(1), id))
    );

    store
        .abandon(WALLET, id, CREATED_AT + 9)
        .expect("abandoned");

    let listed = store.summaries(WALLET).expect("listed");
    assert_eq!(listed[0].state, Some(OperationState::Abandoned));
    assert_eq!(
        store
            .gate_holder(WALLET, &[out_point_gate(1)])
            .expect("holder"),
        None
    );
}

/// The paid failure of one attempt survives a restart, and with it the
/// refusal to send the other attempt again.
#[test]
fn should_read_back_the_paid_failure_of_one_attempt_after_reopen() {
    let failed = OperationState::AttemptFailedPaid {
        height: 30,
        code: 1_005,
    };
    let (persister, _directory, path) = fresh_persister();
    let store = store_of(&persister);
    let id = dispatched_twice(&*store);
    store.set_outcome(id, failed).expect("a paid failure");
    let before = stored(&*store, id);
    drop((store, persister));

    let persister = reopened(&path);
    let store = store_of(&persister);

    assert_eq!(stored(&*store, id), before);
    assert_eq!(before.state, failed);
    assert!(matches!(
        store.note_rebroadcast(id, CREATED_AT + 9),
        Err(OutboxStoreError::NotAllowed { .. })
    ));
}

#[test]
fn should_not_read_an_attempt_whose_bytes_are_not_the_ones_its_hash_names() {
    let (persister, _directory, _path) = fresh_persister();
    let store = store_of(&persister);
    let id = dispatched(&*store, WALLET, probe(Attribution::Unknown));
    let mut altered = attempt().bytes;
    *altered.last_mut().expect("bytes") ^= 1;
    persister
        .lock_conn_for_test()
        .execute(
            "UPDATE outbox_attempts SET bytes = ?2 WHERE op_id = ?1",
            params![id.0.as_slice(), altered],
        )
        .expect("update bytes");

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

#[test]
fn should_remove_a_deleted_wallets_operations_and_leave_another_wallets() {
    let (persister, _directory, _path) = fresh_persister();
    ensure_wallet_meta(&persister, &WALLET);
    ensure_wallet_meta(&persister, &OTHER_WALLET);
    let store = store_of(&persister);
    let removed = dispatched(&*store, WALLET, probe(Attribution::Unknown));
    let closed = inserted(&*store, operation(WALLET, "closed", &[gate(2)]));
    store.record_attempt(closed, attempt()).expect("attempt");
    store.claim_dispatch(closed, CREATED_AT).expect("claim");
    store.set_outcome(closed, LANDED).expect("outcome");
    store.mark_applied(closed, u64::MAX / 2).expect("applied");
    let kept = dispatched(&*store, OTHER_WALLET, probe(Attribution::Unknown));

    persister.delete_wallet_skip_backup(WALLET).expect("delete");

    assert_eq!(store.get(removed).expect("get"), None);
    assert_eq!(store.get(closed).expect("get"), None);
    assert_eq!(store.gate_holder(WALLET, &[gate(1)]).expect("holder"), None);
    assert_eq!(stored(&*store, kept).state, OperationState::Dispatched);
    assert_eq!(rows(&persister, "outbox_operations"), 1);
    assert_eq!(rows(&persister, "outbox_attempts"), 1);
    assert_eq!(rows(&persister, "outbox_gates"), 1);
    // The id is free for a wallet created again under it.
    assert!(matches!(
        store
            .insert(operation(WALLET, "intent", &[gate(1)]))
            .expect("insert"),
        InsertOutcome::Inserted(_)
    ));
}

#[test]
fn should_refuse_the_store_of_a_database_opened_for_recovery() {
    let (persister, _directory, _path) = fresh_recovery_persister(|_| {});

    let refused = persister.pending_operation_store();

    assert!(
        matches!(&refused, Err(OutboxStoreError::Storage(why)) if why.contains("recovery")),
        "{:?}",
        refused.err()
    );
}

/// A wallet whose row never reached the disk (a manual-flush persister that
/// stopped before its first flush) still has the operations it dispatched.
#[test]
fn should_remove_the_operations_of_a_deleted_wallet_that_has_no_wallet_row() {
    let (persister, _directory, _path) = fresh_persister();
    ensure_wallet_meta(&persister, &OTHER_WALLET);
    let store = store_of(&persister);
    let removed = dispatched(&*store, WALLET, probe(Attribution::Unknown));
    let kept = dispatched(&*store, OTHER_WALLET, probe(Attribution::Unknown));

    persister.delete_wallet_skip_backup(WALLET).expect("delete");

    assert_eq!(store.get(removed).expect("get"), None);
    assert_eq!(store.gate_holder(WALLET, &[gate(1)]).expect("holder"), None);
    assert_eq!(stored(&*store, kept).state, OperationState::Dispatched);
    assert_eq!(rows(&persister, "outbox_operations"), 1);
    assert_eq!(rows(&persister, "outbox_attempts"), 1);
    assert_eq!(rows(&persister, "outbox_gates"), 1);
    // With nothing of the wallet left, it is unknown again.
    assert!(persister.delete_wallet_skip_backup(WALLET).is_err());
}

#[test]
fn should_refuse_every_call_of_a_store_kept_past_its_persister() {
    let (persister, _directory, path) = fresh_persister();
    let store = store_of(&persister);
    let id = dispatched(&*store, WALLET, probe(Attribution::Unknown));
    drop(persister);

    let closed = |result: Result<(), OutboxStoreError>| matches!(result, Err(OutboxStoreError::Storage(why)) if why.contains("closed"));
    assert!(closed(store.get(id).map(|_| ())));
    assert!(closed(store.open_operations(WALLET).map(|_| ())));
    assert!(closed(store.mark_applied(id, CREATED_AT)));
    assert!(closed(store.purge_wallet(WALLET).map(|_| ())));

    // The kept store holds nothing open: the path is free for a new
    // persister, whose own store reads what was written.
    let persister = reopened(&path);
    assert_eq!(
        stored(&*store_of(&persister), id).state,
        OperationState::Dispatched
    );
    assert!(closed(store.get(id).map(|_| ())));
}

/// A purge erases the pages it frees, as a wallet's deletion does: the
/// steady `secure_delete` setting clears only pages it rewrites.
#[test]
fn should_leave_no_purged_attempt_legible_in_the_database_file() {
    const PURGED: &str = "PENDING-OPERATION-PROBE-PURGED-WALLET";
    const KEPT: &str = "PENDING-OPERATION-PROBE-KEPT-WALLET";
    let (persister, _directory, path) = fresh_persister();
    let store = store_of(&persister);
    // Attempts large and many enough to fill whole pages of their own.
    let seed = |wallet_id, marker: &str| {
        let id = dispatched(&*store, wallet_id, probe(Attribution::Unknown));
        let bytes: Vec<u8> = marker.bytes().cycle().take(512).collect();
        let conn = persister.lock_conn_for_test();
        for seq in 1..=200 {
            conn.execute(
                "INSERT INTO outbox_attempts
                     (op_id, seq, bytes, st_hash, protocol_version, dispatch)
                 VALUES (?1, ?2, ?3, ?4, 12, 0)",
                params![id.0.as_slice(), seq, bytes, [0u8; 32].as_slice()],
            )
            .expect("seed an attempt");
        }
    };
    seed(WALLET, PURGED);
    seed(OTHER_WALLET, KEPT);
    let occurrences = |marker: &str| {
        let mut bytes = std::fs::read(&path).expect("read the database");
        let mut wal = path.clone().into_os_string();
        wal.push("-wal");
        bytes.extend(std::fs::read(wal).unwrap_or_default());
        bytes
            .windows(marker.len())
            .filter(|window| *window == marker.as_bytes())
            .count()
    };
    assert!(occurrences(PURGED) > 0, "the scan sees what is there");

    assert_eq!(store.purge_wallet(WALLET).expect("purge"), 1);
    assert!(
        pragma(&persister, "freelist_count") > 0,
        "the purge freed whole pages"
    );
    // 2 is FAST, the persister's steady setting, back after the purge.
    assert_eq!(pragma(&persister, "secure_delete"), 2);
    // Closing checkpoints the log into the database file.
    drop((store, persister));

    assert!(occurrences(KEPT) > 0, "the scan sees what is still there");
    assert_eq!(occurrences(PURGED), 0);
}

#[test]
fn should_keep_the_witness_on_reopen_without_changing_the_transaction_id() {
    let (persister, _directory, path) = fresh_persister();
    let store = store_of(&persister);
    let id = inserted(&*store, operation(WALLET, "split", &[]));
    let mut version = PlatformVersion::latest().clone();
    version
        .dpp
        .state_transition_serialization_versions
        .split_form = Some(FeatureVersionBounds {
        min_version: 0,
        max_version: 0,
        default_current_version: 0,
    });
    let mut withdrawal = transition();
    withdrawal.set_signature(vec![7; 65].into());
    let raw =
        RawStateTransition::split(&withdrawal, Some(KeyType::ECDSA_SECP256K1), &version).unwrap();
    let mut signed = attempt();
    signed.protocol_version = version.protocol_version;
    signed.hash = raw.id();
    signed.bytes = raw.transaction;
    signed.witness = raw.witness;
    store.record_attempt(id, signed.clone()).unwrap();
    store.claim_dispatch(id, CREATED_AT).unwrap();
    drop((store, persister));
    let reopened = reopened(&path);
    let record = stored(&*store_of(&reopened), id);
    assert_eq!(record.attempts[0].bytes, signed.bytes);
    assert_eq!(record.attempts[0].witness, signed.witness);
    assert_eq!(record.attempts[0].hash, signed.hash);
}
