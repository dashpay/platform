//! Pending operations in a SQLite file the wallet owns.
//!
//! Every write is one transaction, committed at `synchronous=FULL` with
//! `fullfsync` on: a record that returned stored survives a power loss. The
//! file holds signed transitions and no key material.

use std::fs::File;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use dashcore::Network;
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};

use super::kind::OperationKind;
use super::now;
use super::record::{
    Attempt, DispatchState, Gate, IntentKey, NewOperation, NotAllowed, OperationId, OperationState,
    OperationSummary, PendingOperation, STATE_ABANDONED, STATE_RECORDED,
};
use super::store::{InsertOutcome, OutboxStore, OutboxStoreError, CLOSED_RETENTION};
use super::view::PendingOperationStoreStatus;
use crate::store_file::{canonical_store_path, lock_owner, StoreFileError};
use crate::wallet::platform_wallet::WalletId;

/// The schema this build writes and reads.
const SCHEMA_VERSION: &str = "1";

/// How long a statement waits for a lock another connection holds.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS outbox_meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS outbox_operations (
    op_id BLOB PRIMARY KEY,
    wallet_id BLOB NOT NULL,
    kind INTEGER NOT NULL,
    payload BLOB NOT NULL,
    intent_key TEXT NOT NULL,
    state INTEGER NOT NULL,
    state_data BLOB NOT NULL,
    applied INTEGER NOT NULL,
    open INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    last_attempt_at INTEGER,
    rebroadcasts INTEGER NOT NULL,
    closed_at INTEGER
) WITHOUT ROWID;
CREATE UNIQUE INDEX IF NOT EXISTS outbox_open_intent
    ON outbox_operations (wallet_id, intent_key) WHERE open = 1;
CREATE TABLE IF NOT EXISTS outbox_attempts (
    op_id BLOB NOT NULL,
    seq INTEGER NOT NULL,
    bytes BLOB NOT NULL,
    st_hash BLOB NOT NULL,
    protocol_version INTEGER NOT NULL,
    dispatch INTEGER NOT NULL,
    PRIMARY KEY (op_id, seq)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS outbox_gates (
    wallet_id BLOB NOT NULL,
    gate_kind INTEGER NOT NULL,
    resource BLOB NOT NULL,
    op_id BLOB NOT NULL,
    PRIMARY KEY (wallet_id, gate_kind, resource)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS outbox_gates_operation ON outbox_gates (op_id);
";

/// A store of pending operations in one SQLite file.
///
/// One live store per file: it holds an exclusive lock on `<path>.lock` for
/// its lifetime, because opening a file drops what an earlier process
/// recorded and never dispatched.
pub(crate) struct SqliteOutboxStore {
    conn: Mutex<Connection>,
    _owner_lock: File,
}

/// A row of `outbox_operations`, as this build reads it.
enum Stored {
    /// Every column reads.
    Readable(Box<PendingOperation>),
    /// A kind, a state or a gate this build does not know. The row keeps its
    /// intent key and its gates, which are plain columns.
    Unreadable,
}

fn storage(context: &'static str) -> impl Fn(rusqlite::Error) -> OutboxStoreError {
    move |error| OutboxStoreError::Storage(format!("{context}: {error}"))
}

fn as_i64(value: u64, what: &'static str) -> Result<i64, OutboxStoreError> {
    i64::try_from(value)
        .map_err(|_| OutboxStoreError::Storage(format!("{what} {value} is out of range")))
}

fn operation_id(bytes: &[u8]) -> Result<OperationId, OutboxStoreError> {
    <[u8; 16]>::try_from(bytes)
        .map(OperationId)
        .map_err(|_| OutboxStoreError::Storage("an operation id is not 16 bytes".to_string()))
}

impl SqliteOutboxStore {
    /// Open, or create, the store at `path` for `network`.
    ///
    /// Refused while another live store has the file open, for a file created
    /// for another network, and for a file with a schema this build does not
    /// know. Opening drops the operations an earlier process recorded and
    /// never dispatched, and the closed ones past their retention.
    pub(crate) fn open_path(path: &Path, network: Network) -> Result<Self, OutboxStoreError> {
        Self::open_path_at(path, network, now())
    }

    /// [`Self::open_path`], at the time `now`, in seconds since the Unix epoch.
    pub(crate) fn open_path_at(
        requested: &Path,
        network: Network,
        now: u64,
    ) -> Result<Self, OutboxStoreError> {
        let refused = |error: StoreFileError| match error {
            StoreFileError::AlreadyOpen => OutboxStoreError::AlreadyOpen {
                path: requested.to_path_buf(),
            },
            StoreFileError::NoFileName => OutboxStoreError::Storage(format!(
                "pending operation store path {} has no file name",
                requested.display()
            )),
            StoreFileError::ResolveDirectory { directory, source } => OutboxStoreError::Storage(
                format!("resolve directory {}: {source}", directory.display()),
            ),
            StoreFileError::IsSymlink => OutboxStoreError::Storage(format!(
                "pending operation store path {} is a symlink",
                requested.display()
            )),
            StoreFileError::Inspect { path, source } => {
                OutboxStoreError::Storage(format!("inspect {}: {source}", path.display()))
            }
            StoreFileError::OpenLock { lock_path, source } => {
                OutboxStoreError::Storage(format!("open lock {}: {source}", lock_path.display()))
            }
            StoreFileError::Lock { lock_path, source } => {
                OutboxStoreError::Storage(format!("lock {}: {source}", lock_path.display()))
            }
        };
        let path = canonical_store_path(requested).map_err(refused)?;
        let owner_lock = lock_owner(&path).map_err(refused)?;

        let mut conn = Connection::open(&path).map_err(storage("open sqlite"))?;
        conn.busy_timeout(BUSY_TIMEOUT)
            .map_err(storage("set busy timeout"))?;
        // `fullfsync` makes the sync an `F_FULLFSYNC` on Apple platforms,
        // where a plain `fsync` does not flush the drive's own cache.
        for (pragma, value) in [
            ("journal_mode", "WAL"),
            ("synchronous", "FULL"),
            ("fullfsync", "ON"),
        ] {
            conn.pragma_update(None, pragma, value)
                .map_err(storage("set pragma"))?;
        }

        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage("begin"))?;
        tx.execute_batch(SCHEMA).map_err(storage("create schema"))?;
        Self::check_meta(&tx, "schema_version", SCHEMA_VERSION, |found| {
            OutboxStoreError::UnknownSchema(found)
        })?;
        let network = network.to_string();
        Self::check_meta(&tx, "network", &network, |found| {
            OutboxStoreError::WrongNetwork {
                found,
                expected: network.clone(),
            }
        })?;
        Self::clean_up(&tx, now)?;
        tx.commit().map_err(storage("commit"))?;

        Ok(Self {
            conn: Mutex::new(conn),
            _owner_lock: owner_lock,
        })
    }

    /// Write `expected` under `key` in a new file, or refuse a file that
    /// holds another value.
    fn check_meta(
        tx: &Transaction<'_>,
        key: &'static str,
        expected: &str,
        mismatch: impl FnOnce(String) -> OutboxStoreError,
    ) -> Result<(), OutboxStoreError> {
        let found: Option<String> = tx
            .query_row(
                "SELECT value FROM outbox_meta WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()
            .map_err(storage("read meta"))?;
        match found {
            Some(found) if found == expected => Ok(()),
            Some(found) => Err(mismatch(found)),
            None => tx
                .execute(
                    "INSERT INTO outbox_meta (key, value) VALUES (?1, ?2)",
                    params![key, expected],
                )
                .map(|_| ())
                .map_err(storage("write meta")),
        }
    }

    /// Drop what needs no resolution: operations recorded and never
    /// dispatched (the dispatch claim is durable before the first dispatch,
    /// so nothing of them left the wallet), and closed operations past their
    /// retention.
    fn clean_up(tx: &Transaction<'_>, now: u64) -> Result<(), OutboxStoreError> {
        let horizon = as_i64(now.saturating_sub(CLOSED_RETENTION.as_secs()), "time")?;
        let dropped = "SELECT op_id FROM outbox_operations
             WHERE state = ?1 OR (open = 0 AND closed_at IS NOT NULL AND closed_at < ?2)";
        for table in ["outbox_attempts", "outbox_gates"] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE op_id IN ({dropped})"),
                params![STATE_RECORDED, horizon],
            )
            .map_err(storage("clean up"))?;
        }
        tx.execute(
            "DELETE FROM outbox_operations
             WHERE state = ?1 OR (open = 0 AND closed_at IS NOT NULL AND closed_at < ?2)",
            params![STATE_RECORDED, horizon],
        )
        .map_err(storage("clean up"))?;
        Ok(())
    }

    fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Run `work` in one write transaction, committed if it succeeds.
    fn write<T>(
        &self,
        work: impl FnOnce(&Transaction<'_>) -> Result<T, OutboxStoreError>,
    ) -> Result<T, OutboxStoreError> {
        let mut conn = self.conn();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage("begin"))?;
        let value = work(&tx)?;
        tx.commit().map_err(storage("commit"))?;
        Ok(value)
    }

    /// The row with this id, as this build reads it.
    fn read(conn: &Connection, id: OperationId) -> Result<Option<Stored>, OutboxStoreError> {
        type Row = (
            Vec<u8>,
            i64,
            Vec<u8>,
            String,
            i64,
            Vec<u8>,
            bool,
            i64,
            Option<i64>,
            i64,
            Option<i64>,
        );
        let row: Option<Row> = conn
            .query_row(
                "SELECT wallet_id, kind, payload, intent_key, state, state_data, applied,
                        created_at, last_attempt_at, rebroadcasts, closed_at
                 FROM outbox_operations WHERE op_id = ?1",
                params![id.0.as_slice()],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                        row.get(7)?,
                        row.get(8)?,
                        row.get(9)?,
                        row.get(10)?,
                    ))
                },
            )
            .optional()
            .map_err(storage("read operation"))?;
        let Some(row) = row else {
            return Ok(None);
        };

        let mut gates = Vec::new();
        let mut gates_read = true;
        {
            let mut statement = conn
                .prepare(
                    "SELECT gate_kind, resource FROM outbox_gates
                     WHERE op_id = ?1 ORDER BY gate_kind, resource",
                )
                .map_err(storage("read gates"))?;
            let rows = statement
                .query_map(params![id.0.as_slice()], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?))
                })
                .map_err(storage("read gates"))?;
            for gate in rows {
                let (kind, resource) = gate.map_err(storage("read gates"))?;
                match u8::try_from(kind)
                    .ok()
                    .and_then(|kind| Gate::decode(kind, &resource))
                {
                    Some(gate) => gates.push(gate),
                    None => gates_read = false,
                }
            }
        }

        let mut attempts = Vec::new();
        let mut attempts_read = true;
        {
            let mut statement = conn
                .prepare(
                    "SELECT bytes, st_hash, protocol_version, dispatch FROM outbox_attempts
                     WHERE op_id = ?1 ORDER BY seq",
                )
                .map_err(storage("read attempts"))?;
            let rows = statement
                .query_map(params![id.0.as_slice()], |row| {
                    Ok((
                        row.get::<_, Vec<u8>>(0)?,
                        row.get::<_, Vec<u8>>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, i64>(3)?,
                    ))
                })
                .map_err(storage("read attempts"))?;
            for attempt in rows {
                let (bytes, hash, protocol_version, dispatch) =
                    attempt.map_err(storage("read attempts"))?;
                let read = (|| {
                    Some(Attempt {
                        bytes,
                        hash: <[u8; 32]>::try_from(hash.as_slice()).ok()?,
                        protocol_version: u32::try_from(protocol_version).ok()?,
                        dispatch: DispatchState::from_tag(u8::try_from(dispatch).ok()?)?,
                    })
                })();
                match read {
                    Some(attempt) => attempts.push(attempt),
                    None => attempts_read = false,
                }
            }
        }

        let (
            wallet_id,
            kind,
            payload,
            intent_key,
            state,
            state_data,
            applied,
            created_at,
            last_attempt_at,
            rebroadcasts,
            closed_at,
        ) = row;
        let operation = (|| {
            if !gates_read || !attempts_read {
                return None;
            }
            let optional_time = |time: Option<i64>| match time {
                Some(time) => u64::try_from(time).ok().map(Some),
                None => Some(None),
            };
            Some(PendingOperation {
                id,
                wallet_id: WalletId::try_from(wallet_id.as_slice()).ok()?,
                kind: OperationKind::decode(u16::try_from(kind).ok()?, &payload)?,
                intent_key: IntentKey::new(intent_key),
                gates,
                attempts,
                state: OperationState::decode(u8::try_from(state).ok()?, &state_data)?,
                applied,
                created_at: u64::try_from(created_at).ok()?,
                last_attempt_at: optional_time(last_attempt_at)?,
                rebroadcasts: u32::try_from(rebroadcasts).ok()?,
                closed_at: optional_time(closed_at)?,
            })
        })();
        Ok(Some(match operation {
            Some(operation) => Stored::Readable(Box::new(operation)),
            None => Stored::Unreadable,
        }))
    }

    /// The readable operation with this id, to change it.
    fn read_to_change(
        conn: &Connection,
        id: OperationId,
    ) -> Result<PendingOperation, OutboxStoreError> {
        match Self::read(conn, id)? {
            Some(Stored::Readable(operation)) => Ok(*operation),
            Some(Stored::Unreadable) => Err(OutboxStoreError::Unreadable(id)),
            None => Err(OutboxStoreError::NotFound(id)),
        }
    }

    /// Apply `change` to the operation and write what it changed.
    fn change(
        &self,
        id: OperationId,
        change: impl FnOnce(&mut PendingOperation) -> Result<(), NotAllowed>,
    ) -> Result<(), OutboxStoreError> {
        self.write(|tx| {
            let mut operation = Self::read_to_change(tx, id)?;
            let stored_attempts = operation.attempts.len();
            change(&mut operation).map_err(|refused| OutboxStoreError::not_allowed(id, refused))?;

            let (state, state_data) = operation.state.encode();
            let time = |time: Option<u64>| time.map(|time| as_i64(time, "time")).transpose();
            tx.execute(
                "UPDATE outbox_operations
                 SET state = ?2, state_data = ?3, applied = ?4, open = ?5,
                     last_attempt_at = ?6, rebroadcasts = ?7, closed_at = ?8
                 WHERE op_id = ?1",
                params![
                    id.0.as_slice(),
                    state,
                    state_data,
                    operation.applied,
                    operation.is_open(),
                    time(operation.last_attempt_at)?,
                    operation.rebroadcasts,
                    time(operation.closed_at)?,
                ],
            )
            .map_err(storage("update operation"))?;

            for (seq, attempt) in operation.attempts.iter().enumerate() {
                let seq = as_i64(seq as u64, "attempt number")?;
                if (seq as usize) < stored_attempts {
                    tx.execute(
                        "UPDATE outbox_attempts SET dispatch = ?3 WHERE op_id = ?1 AND seq = ?2",
                        params![id.0.as_slice(), seq, attempt.dispatch.tag()],
                    )
                    .map_err(storage("update attempt"))?;
                } else {
                    tx.execute(
                        "INSERT INTO outbox_attempts
                             (op_id, seq, bytes, st_hash, protocol_version, dispatch)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        params![
                            id.0.as_slice(),
                            seq,
                            attempt.bytes,
                            attempt.hash.as_slice(),
                            attempt.protocol_version,
                            attempt.dispatch.tag(),
                        ],
                    )
                    .map_err(storage("insert attempt"))?;
                }
            }

            if !operation.is_open() {
                tx.execute(
                    "DELETE FROM outbox_gates WHERE op_id = ?1",
                    params![id.0.as_slice()],
                )
                .map_err(storage("release gates"))?;
            }
            Ok(())
        })
    }

    /// The open operation of the wallet that holds `gate`.
    fn holder_of(
        conn: &Connection,
        wallet_id: WalletId,
        gate: &Gate,
    ) -> Result<Option<OperationId>, OutboxStoreError> {
        let holder: Option<Vec<u8>> = conn
            .query_row(
                "SELECT op_id FROM outbox_gates
                 WHERE wallet_id = ?1 AND gate_kind = ?2 AND resource = ?3",
                params![wallet_id.as_slice(), gate.kind_tag(), gate.resource()],
                |row| row.get(0),
            )
            .optional()
            .map_err(storage("read gate"))?;
        holder.as_deref().map(operation_id).transpose()
    }

    /// Store the operation `id` under a kind no build knows, as a newer
    /// build's row reads to this one.
    #[cfg(test)]
    pub(crate) fn make_unreadable(&self, id: OperationId) {
        self.conn()
            .execute(
                "UPDATE outbox_operations SET kind = 65535 WHERE op_id = ?1",
                params![id.0.as_slice()],
            )
            .expect("update kind");
    }

    /// The value of a pragma on the store's connection.
    #[cfg(test)]
    pub(crate) fn pragma(&self, name: &str) -> i64 {
        self.conn()
            .pragma_query_value(None, name, |row| row.get(0))
            .expect("read pragma")
    }
}

impl OutboxStore for SqliteOutboxStore {
    fn status(&self) -> PendingOperationStoreStatus {
        PendingOperationStoreStatus::File
    }

    fn insert(&self, new: NewOperation) -> Result<InsertOutcome, OutboxStoreError> {
        self.write(|tx| {
            let holder: Option<Vec<u8>> = tx
                .query_row(
                    "SELECT op_id FROM outbox_operations
                     WHERE wallet_id = ?1 AND intent_key = ?2 AND open = 1",
                    params![new.wallet_id.as_slice(), new.intent_key.as_str()],
                    |row| row.get(0),
                )
                .optional()
                .map_err(storage("read intent"))?;
            if let Some(holder) = holder {
                return Ok(InsertOutcome::IntentHeld {
                    by: operation_id(&holder)?,
                });
            }
            for gate in &new.gates {
                if let Some(by) = Self::holder_of(tx, new.wallet_id, gate)? {
                    return Ok(InsertOutcome::GateHeld { gate: *gate, by });
                }
            }

            let id: Vec<u8> = tx
                .query_row("SELECT randomblob(16)", [], |row| row.get(0))
                .map_err(storage("mint id"))?;
            let id = operation_id(&id)?;
            let (state, state_data) = OperationState::Recorded.encode();
            // The partial unique index on open intent keys and the primary
            // key of the gates refuse what the reads above let through.
            tx.execute(
                "INSERT INTO outbox_operations
                     (op_id, wallet_id, kind, payload, intent_key, state, state_data, applied,
                      open, created_at, last_attempt_at, rebroadcasts, closed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, 1, ?8, NULL, 0, NULL)",
                params![
                    id.0.as_slice(),
                    new.wallet_id.as_slice(),
                    new.kind.tag(),
                    new.kind.payload(),
                    new.intent_key.as_str(),
                    state,
                    state_data,
                    as_i64(new.created_at, "time")?,
                ],
            )
            .map_err(storage("insert operation"))?;
            for gate in &new.gates {
                tx.execute(
                    "INSERT INTO outbox_gates (wallet_id, gate_kind, resource, op_id)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![
                        new.wallet_id.as_slice(),
                        gate.kind_tag(),
                        gate.resource(),
                        id.0.as_slice(),
                    ],
                )
                .map_err(storage("insert gate"))?;
            }
            Ok(InsertOutcome::Inserted(id))
        })
    }

    fn record_attempt(&self, id: OperationId, attempt: Attempt) -> Result<(), OutboxStoreError> {
        self.change(id, |operation| operation.record_attempt(attempt))
    }

    fn claim_dispatch(&self, id: OperationId, at: u64) -> Result<(), OutboxStoreError> {
        self.change(id, |operation| operation.claim_dispatch(at))
    }

    fn note_delivery(
        &self,
        id: OperationId,
        dispatch: DispatchState,
    ) -> Result<(), OutboxStoreError> {
        self.change(id, |operation| operation.note_delivery(dispatch))
    }

    fn withdraw(&self, id: OperationId) -> Result<(), OutboxStoreError> {
        self.write(|tx| {
            Self::read_to_change(tx, id)?
                .check_withdraw()
                .map_err(|refused| OutboxStoreError::not_allowed(id, refused))?;
            for table in ["outbox_attempts", "outbox_gates", "outbox_operations"] {
                tx.execute(
                    &format!("DELETE FROM {table} WHERE op_id = ?1"),
                    params![id.0.as_slice()],
                )
                .map_err(storage("withdraw"))?;
            }
            Ok(())
        })
    }

    fn set_outcome(
        &self,
        id: OperationId,
        outcome: OperationState,
    ) -> Result<(), OutboxStoreError> {
        self.change(id, |operation| operation.set_outcome(outcome))
    }

    fn mark_applied(&self, id: OperationId, at: u64) -> Result<(), OutboxStoreError> {
        self.change(id, |operation| operation.mark_applied(at))
    }

    fn note_rebroadcast(&self, id: OperationId, at: u64) -> Result<(), OutboxStoreError> {
        self.change(id, |operation| operation.note_rebroadcast(at))
    }

    fn abandon(
        &self,
        wallet_id: WalletId,
        id: OperationId,
        at: u64,
    ) -> Result<(), OutboxStoreError> {
        // A row this build cannot read is closed on its plain columns: it
        // was written by another build, so no send of this process holds it.
        let unreadable = self.write(|tx| {
            let owner: Option<Vec<u8>> = tx
                .query_row(
                    "SELECT wallet_id FROM outbox_operations WHERE op_id = ?1",
                    params![id.0.as_slice()],
                    |row| row.get(0),
                )
                .optional()
                .map_err(storage("read operation"))?;
            if owner.as_deref() != Some(wallet_id.as_slice()) {
                return Err(OutboxStoreError::NotFound(id));
            }
            match Self::read(tx, id)? {
                Some(Stored::Readable(_)) => return Ok(false),
                Some(Stored::Unreadable) => {}
                None => return Err(OutboxStoreError::NotFound(id)),
            }
            let (state, state_data) = OperationState::Abandoned { at }.encode();
            debug_assert_eq!(state, STATE_ABANDONED);
            let closed = tx
                .execute(
                    "UPDATE outbox_operations
                     SET state = ?2, state_data = ?3, open = 0, closed_at = ?4
                     WHERE op_id = ?1 AND open = 1",
                    params![id.0.as_slice(), state, state_data, as_i64(at, "time")?],
                )
                .map_err(storage("abandon"))?;
            if closed == 0 {
                return Err(OutboxStoreError::Unreadable(id));
            }
            tx.execute(
                "DELETE FROM outbox_gates WHERE op_id = ?1",
                params![id.0.as_slice()],
            )
            .map_err(storage("release gates"))?;
            Ok(true)
        })?;
        if unreadable {
            return Ok(());
        }
        self.change(id, |operation| operation.abandon(at))
    }

    fn summaries(&self, wallet_id: WalletId) -> Result<Vec<OperationSummary>, OutboxStoreError> {
        type Row = (
            Vec<u8>,
            i64,
            Vec<u8>,
            i64,
            Vec<u8>,
            bool,
            bool,
            i64,
            Option<i64>,
            i64,
            Option<i64>,
        );
        let conn = self.conn();
        let rows: Vec<Row> = {
            let mut statement = conn
                .prepare(
                    "SELECT op_id, kind, payload, state, state_data, applied, open, created_at,
                            last_attempt_at, rebroadcasts, closed_at
                     FROM outbox_operations WHERE wallet_id = ?1 ORDER BY created_at, op_id",
                )
                .map_err(storage("list operations"))?;
            let rows = statement
                .query_map(params![wallet_id.as_slice()], |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                        row.get(7)?,
                        row.get(8)?,
                        row.get(9)?,
                        row.get(10)?,
                    ))
                })
                .map_err(storage("list operations"))?;
            rows.collect::<Result<_, _>>()
                .map_err(storage("list operations"))?
        };
        let mut all = Vec::with_capacity(rows.len());
        for (id, kind, payload, state, state_data, applied, open, created, last, sent, closed) in
            rows
        {
            let id = operation_id(&id)?;
            let readable = matches!(Self::read(&conn, id)?, Some(Stored::Readable(_)));
            let time = |time: Option<i64>| time.and_then(|time| u64::try_from(time).ok());
            let kind_tag = u16::try_from(kind).unwrap_or(u16::MAX);
            all.push(OperationSummary {
                id,
                wallet_id,
                kind_tag,
                kind: OperationKind::decode(kind_tag, &payload),
                state: u8::try_from(state)
                    .ok()
                    .and_then(|state| OperationState::decode(state, &state_data)),
                readable,
                applied,
                open,
                created_at: u64::try_from(created).unwrap_or(0),
                last_attempt_at: time(last),
                rebroadcasts: u32::try_from(sent).unwrap_or(u32::MAX),
                closed_at: time(closed),
            });
        }
        Ok(all)
    }

    fn get(&self, id: OperationId) -> Result<Option<PendingOperation>, OutboxStoreError> {
        match Self::read(&self.conn(), id)? {
            Some(Stored::Readable(operation)) => Ok(Some(*operation)),
            Some(Stored::Unreadable) => Err(OutboxStoreError::Unreadable(id)),
            None => Ok(None),
        }
    }

    fn open_operations(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<PendingOperation>, OutboxStoreError> {
        let conn = self.conn();
        let ids: Vec<Vec<u8>> = {
            let mut statement = conn
                .prepare(
                    "SELECT op_id FROM outbox_operations
                     WHERE wallet_id = ?1 AND open = 1 ORDER BY created_at, op_id",
                )
                .map_err(storage("list operations"))?;
            let rows = statement
                .query_map(params![wallet_id.as_slice()], |row| row.get(0))
                .map_err(storage("list operations"))?;
            rows.collect::<Result<_, _>>()
                .map_err(storage("list operations"))?
        };
        let mut open = Vec::with_capacity(ids.len());
        for id in ids {
            match Self::read(&conn, operation_id(&id)?)? {
                Some(Stored::Readable(operation)) => open.push(*operation),
                // It keeps its intent key and its gates; a build that reads
                // it resolves it.
                Some(Stored::Unreadable) | None => {}
            }
        }
        Ok(open)
    }

    fn gate_holder(
        &self,
        wallet_id: WalletId,
        gates: &[Gate],
    ) -> Result<Option<(Gate, OperationId)>, OutboxStoreError> {
        let conn = self.conn();
        for gate in gates {
            if let Some(holder) = Self::holder_of(&conn, wallet_id, gate)? {
                return Ok(Some((*gate, holder)));
            }
        }
        Ok(None)
    }

    fn purge_wallet(&self, wallet_id: WalletId) -> Result<usize, OutboxStoreError> {
        self.write(|tx| {
            tx.execute(
                "DELETE FROM outbox_attempts WHERE op_id IN
                     (SELECT op_id FROM outbox_operations WHERE wallet_id = ?1)",
                params![wallet_id.as_slice()],
            )
            .map_err(storage("purge attempts"))?;
            tx.execute(
                "DELETE FROM outbox_gates WHERE wallet_id = ?1",
                params![wallet_id.as_slice()],
            )
            .map_err(storage("purge gates"))?;
            tx.execute(
                "DELETE FROM outbox_operations WHERE wallet_id = ?1",
                params![wallet_id.as_slice()],
            )
            .map_err(storage("purge operations"))
        })
    }
}
