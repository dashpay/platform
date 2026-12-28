//! Pending operations in the wallet database.
//!
//! [`SqliteOutboxStore`] is the [`OutboxStore`] of a [`SqlitePersister`]'s
//! database: the operations a wallet sent, or is about to send, and does not
//! know the outcome of, in the `outbox_*` tables (migration V029), on the
//! persister's own connection.
//!
//! Every write is one transaction, committed at `synchronous=EXTRA` with
//! `fullfsync` on, whatever the persister is configured with: a record that
//! returned stored survives a power loss, which the engine relies on when it
//! sends a transition right after its dispatch is claimed. The two settings
//! are raised for the write and put back after it, so the persister's own
//! commits keep the durability its configuration asks for. Checkpoints, which
//! move a record out of the WAL later, are synced through to the drive on
//! every connection that can write (`sqlite::conn::open_conn`).
//!
//! An operation's attempts and gates go with its row, by foreign key.
//!
//! [`SqlitePersister`]: crate::sqlite::persister::SqlitePersister

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, Weak};
use std::time::{SystemTime, UNIX_EPOCH};

use dpp::util::hash::hash_single;
use platform_wallet::outbox::kind::OperationKind;
use platform_wallet::outbox::record::{
    Attempt, DispatchState, Gate, IntentKey, NewOperation, NotAllowed, OperationId, OperationState,
    OperationSummary, PendingOperation, StoredState, STATE_RECORDED,
};
use platform_wallet::outbox::store::{
    InsertOutcome, OutboxStore, OutboxStoreError, CLOSED_RETENTION,
};
use platform_wallet::wallet::platform_wallet::WalletId;
use platform_wallet::PendingOperationStoreStatus;
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};

use crate::sqlite::config::Synchronous;
use crate::sqlite::persister::{raise_secure_delete_for_erase, restore_secure_delete_steady_state};

/// `PRAGMA synchronous` as SQLite reports `EXTRA`, its highest setting.
const SYNCHRONOUS_EXTRA: i64 = 3;

/// The pending operation store of one wallet database.
///
/// Taken from its persister
/// ([`SqlitePersister::pending_operation_store`](crate::sqlite::persister::SqlitePersister::pending_operation_store)),
/// which hands out one store for its lifetime, and given to the wallet
/// manager built over that persister. It uses the persister's connection
/// and keeps no claim on it: once the persister is dropped the database is
/// closed, and every call of the store answers
/// [`OutboxStoreError::Storage`].
pub struct SqliteOutboxStore {
    conn: Weak<Mutex<Connection>>,
    /// Set by the persister as it is dropped, under the connection's lock:
    /// a call in flight then can keep the connection alive for a moment, and
    /// must not let a later call through.
    closed: AtomicBool,
    /// The `synchronous` setting the persister runs at between this store's
    /// writes.
    steady_synchronous: Synchronous,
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

/// The height column of a stored state.
fn height(state: StoredState) -> Result<Option<i64>, OutboxStoreError> {
    state
        .height
        .map(|height| as_i64(height, "height"))
        .transpose()
}

fn operation_id(bytes: &[u8]) -> Result<OperationId, OutboxStoreError> {
    <[u8; 16]>::try_from(bytes)
        .map(OperationId)
        .map_err(|_| OutboxStoreError::Storage("an operation id is not 16 bytes".to_string()))
}

/// The time, in seconds since the Unix epoch.
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Run `work` on `conn` with commits synced through to the drive, then put
/// the connection back at `steady`.
///
/// `fullfsync` makes the sync an `F_FULLFSYNC` on Apple platforms, where a
/// plain `fsync` does not flush the drive's own cache. A setting that does
/// not take is not always an error, so both are read back before `work`
/// runs: a write that would commit at less than `EXTRA`, or without
/// `fullfsync`, is refused.
///
/// `EXTRA` and not `FULL`: with a rollback journal (the persister accepts
/// `JournalMode::Delete`) `FULL` does not sync the directory after the
/// journal is unlinked, so a power loss right after a commit can still roll
/// it back. In WAL mode the two are the same.
fn with_power_loss_durability<T>(
    conn: &mut Connection,
    steady: Synchronous,
    work: impl FnOnce(&mut Connection) -> Result<T, OutboxStoreError>,
) -> Result<T, OutboxStoreError> {
    let raise = match steady {
        // `validate_config` refuses `Off`; raised all the same.
        Synchronous::Off | Synchronous::Normal | Synchronous::Full => true,
        Synchronous::Extra => false,
    };
    let steady_fullfsync: i64 = conn
        .pragma_query_value(None, "fullfsync", |row| row.get(0))
        .map_err(storage("read fullfsync"))?;
    // From the first setting changed, every way out puts both back.
    let raised = (|| {
        conn.pragma_update(None, "fullfsync", "ON")
            .map_err(storage("set fullfsync"))?;
        if raise {
            conn.pragma_update(None, "synchronous", "EXTRA")
                .map_err(storage("set synchronous"))?;
        }
        let raised_synchronous = conn
            .pragma_query_value(None, "synchronous", |row| row.get::<_, i64>(0))
            .map_err(storage("read synchronous"))?;
        let raised_fullfsync = conn
            .pragma_query_value(None, "fullfsync", |row| row.get::<_, i64>(0))
            .map_err(storage("read fullfsync"))?;
        Ok((raised_synchronous, raised_fullfsync))
    })();
    let result = match raised {
        Ok((raised_synchronous, 1)) if raised_synchronous >= SYNCHRONOUS_EXTRA => work(conn),
        Ok((raised_synchronous, raised_fullfsync)) => Err(OutboxStoreError::Storage(format!(
            "synchronous is {raised_synchronous} and fullfsync is {raised_fullfsync}, so a commit \
             would not be synced to disk"
        ))),
        Err(error) => Err(error),
    };
    // A connection left at the stronger setting loses nothing but speed.
    if raise {
        if let Err(error) = conn.pragma_update(None, "synchronous", steady.pragma_value()) {
            tracing::warn!(%error, "synchronous could not be put back after a pending operation write");
        }
    }
    if steady_fullfsync == 0 {
        if let Err(error) = conn.pragma_update(None, "fullfsync", "OFF") {
            tracing::warn!(%error, "fullfsync could not be put back after a pending operation write");
        }
    }
    result
}

impl SqliteOutboxStore {
    /// The store over `conn`, a connection to a migrated wallet database
    /// that runs at `steady_synchronous`.
    ///
    /// Opening drops the operations an earlier process recorded and never
    /// dispatched, and the closed ones past their retention. An operation
    /// that is being signed in another process which has the database open
    /// is dropped with them, and that process then sends nothing for it.
    pub(crate) fn open(
        conn: Weak<Mutex<Connection>>,
        steady_synchronous: Synchronous,
    ) -> Result<Self, OutboxStoreError> {
        let store = Self {
            conn,
            closed: AtomicBool::new(false),
            steady_synchronous,
        };
        let horizon = now().saturating_sub(CLOSED_RETENTION.as_secs());
        store.write(|tx| Self::clean_up(tx, horizon))?;
        Ok(store)
    }

    /// Drop what needs no resolution: operations recorded and never
    /// dispatched (the dispatch claim is durable before the first dispatch,
    /// so nothing of them left the wallet), and closed operations past their
    /// retention: those closed before `horizon`.
    fn clean_up(tx: &Transaction<'_>, horizon: u64) -> Result<(), OutboxStoreError> {
        tx.execute(
            "DELETE FROM outbox_operations
             WHERE state = ?1 OR (open = 0 AND closed_at IS NOT NULL AND closed_at < ?2)",
            params![STATE_RECORDED, as_i64(horizon, "time")?],
        )
        .map_err(storage("clean up"))?;
        Ok(())
    }

    /// Run `work` on the persister's connection.
    fn with_conn<T>(
        &self,
        work: impl FnOnce(&mut Connection) -> Result<T, OutboxStoreError>,
    ) -> Result<T, OutboxStoreError> {
        // The persister holds the connection; with it gone the database is
        // closed, and its path may be open again under another persister.
        let closed = || {
            OutboxStoreError::Storage(
                "the wallet database is closed: its persister was dropped".to_string(),
            )
        };
        let conn = self.conn.upgrade().ok_or_else(closed)?;
        // A poisoned lock is a connection its persister no longer uses.
        let mut conn = conn.lock().map_err(|_| {
            OutboxStoreError::Storage("the database connection lock is poisoned".to_string())
        })?;
        // Read under the lock the persister sets it under: the connection
        // can outlive the persister for as long as a call in flight holds it.
        if self.closed.load(Ordering::Acquire) {
            return Err(closed());
        }
        work(&mut conn)
    }

    /// Refuse every later call. The persister calls it as it is dropped,
    /// holding the connection's lock, so no call is in flight.
    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }

    /// Run `work` on one snapshot of the database, so what it reads with
    /// several statements is one committed state also when another
    /// connection writes meanwhile.
    fn snapshot<T>(
        &self,
        work: impl FnOnce(&Connection) -> Result<T, OutboxStoreError>,
    ) -> Result<T, OutboxStoreError> {
        self.with_conn(|conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(storage("begin read"))?;
            // Read only: dropped, it rolls back to nothing.
            work(&tx)
        })
    }

    /// Run `work` in one write transaction, committed if it succeeds and
    /// synced to disk before this returns.
    fn write<T>(
        &self,
        work: impl FnOnce(&Transaction<'_>) -> Result<T, OutboxStoreError>,
    ) -> Result<T, OutboxStoreError> {
        self.with_conn(|conn| Self::write_on(conn, self.steady_synchronous, work))
    }

    fn write_on<T>(
        conn: &mut Connection,
        steady_synchronous: Synchronous,
        work: impl FnOnce(&Transaction<'_>) -> Result<T, OutboxStoreError>,
    ) -> Result<T, OutboxStoreError> {
        with_power_loss_durability(conn, steady_synchronous, |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage("begin"))?;
            let value = work(&tx)?;
            tx.commit().map_err(storage("commit"))?;
            Ok(value)
        })
    }

    /// The row with this id, as this build reads it.
    fn read(conn: &Connection, id: OperationId) -> Result<Option<Stored>, OutboxStoreError> {
        type Row = (
            Vec<u8>,
            i64,
            Vec<u8>,
            String,
            i64,
            Option<i64>,
            Option<i64>,
            bool,
            i64,
            Option<i64>,
            i64,
            Option<i64>,
        );
        let row: Option<Row> = conn
            .query_row(
                "SELECT wallet_id, kind, payload, intent_key, state, state_height,
                        state_detail, applied, created_at, last_attempt_at, rebroadcasts,
                        closed_at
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
                        row.get(11)?,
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
                .prepare_cached(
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
                .prepare_cached(
                    "SELECT bytes, st_hash, protocol_version, dispatch, witness FROM outbox_attempts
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
                        row.get::<_, Option<Vec<u8>>>(4)?,
                    ))
                })
                .map_err(storage("read attempts"))?;
            for attempt in rows {
                let (bytes, hash, protocol_version, dispatch, witness) =
                    attempt.map_err(storage("read attempts"))?;
                let read = (|| {
                    let hash = <[u8; 32]>::try_from(hash.as_slice()).ok()?;
                    // Bytes that are not the ones the hash names are not the
                    // transition that was sent.
                    if hash_single(&bytes) != hash {
                        return None;
                    }
                    Some(Attempt {
                        bytes,
                        witness,
                        hash,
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
            state_height,
            state_detail,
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
            let optional = |value: Option<i64>| match value {
                Some(value) => u64::try_from(value).ok().map(Some),
                None => Some(None),
            };
            let state = StoredState {
                tag: u8::try_from(state).ok()?,
                height: optional(state_height)?,
                detail: match state_detail {
                    Some(detail) => Some(u32::try_from(detail).ok()?),
                    None => None,
                },
            };
            Some(PendingOperation {
                id,
                wallet_id: WalletId::try_from(wallet_id.as_slice()).ok()?,
                kind: OperationKind::decode(u16::try_from(kind).ok()?, &payload)?,
                intent_key: IntentKey::new(intent_key),
                gates,
                attempts,
                state: OperationState::decode(state)?,
                applied,
                created_at: u64::try_from(created_at).ok()?,
                last_attempt_at: optional(last_attempt_at)?,
                rebroadcasts: u32::try_from(rebroadcasts).ok()?,
                closed_at: optional(closed_at)?,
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

            let state = operation.state.encode();
            let time = |time: Option<u64>| time.map(|time| as_i64(time, "time")).transpose();
            tx.execute(
                "UPDATE outbox_operations
                 SET state = ?2, state_height = ?3, state_detail = ?4, applied = ?5, open = ?6,
                     last_attempt_at = ?7, rebroadcasts = ?8, closed_at = ?9
                 WHERE op_id = ?1",
                params![
                    id.0.as_slice(),
                    state.tag,
                    height(state)?,
                    state.detail,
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
                             (op_id, seq, bytes, st_hash, protocol_version, dispatch, witness)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                        params![
                            id.0.as_slice(),
                            seq,
                            attempt.bytes,
                            attempt.hash.as_slice(),
                            attempt.protocol_version,
                            attempt.dispatch.tag(),
                            attempt.witness,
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
            let state = OperationState::Recorded.encode();
            // The partial unique index on open intent keys and the primary
            // key of the gates refuse what the reads above let through.
            tx.execute(
                "INSERT INTO outbox_operations
                     (op_id, wallet_id, kind, payload, intent_key, state, state_height,
                      state_detail, applied, open, created_at, last_attempt_at, rebroadcasts,
                      closed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, 1, ?9, NULL, 0, NULL)",
                params![
                    id.0.as_slice(),
                    new.wallet_id.as_slice(),
                    new.kind.tag(),
                    new.kind.payload(),
                    new.intent_key.as_str(),
                    state.tag,
                    height(state)?,
                    state.detail,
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
            tx.execute(
                "DELETE FROM outbox_operations WHERE op_id = ?1",
                params![id.0.as_slice()],
            )
            .map_err(storage("withdraw"))?;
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
        let owner: Option<Vec<u8>> = self.snapshot(|conn| {
            conn.query_row(
                "SELECT wallet_id FROM outbox_operations WHERE op_id = ?1",
                params![id.0.as_slice()],
                |row| row.get(0),
            )
            .optional()
            .map_err(storage("read owner"))
        })?;
        if owner.as_deref() != Some(wallet_id.as_slice()) {
            return Err(OutboxStoreError::NotFound(id));
        }
        match self.change(id, |operation| operation.abandon(at)) {
            // A row this build cannot read is closed on its plain columns:
            // another build wrote it, so no send of this process holds it,
            // and this build can never resolve it.
            Err(OutboxStoreError::Unreadable(_)) => self.write(|tx| {
                let state = OperationState::Abandoned.encode();
                let closed = tx
                    .execute(
                        "UPDATE outbox_operations
                         SET state = ?2, state_height = NULL, state_detail = NULL, open = 0,
                             closed_at = ?3
                         WHERE op_id = ?1 AND open = 1",
                        params![id.0.as_slice(), state.tag, as_i64(at, "time")?],
                    )
                    .map_err(storage("abandon operation"))?;
                if closed == 0 {
                    return Err(OutboxStoreError::Unreadable(id));
                }
                tx.execute(
                    "DELETE FROM outbox_gates WHERE op_id = ?1",
                    params![id.0.as_slice()],
                )
                .map_err(storage("release gates"))?;
                Ok(())
            }),
            changed => changed,
        }
    }

    fn summaries(&self, wallet_id: WalletId) -> Result<Vec<OperationSummary>, OutboxStoreError> {
        self.snapshot(|conn| Self::summaries_of(conn, wallet_id))
    }

    fn get(&self, id: OperationId) -> Result<Option<PendingOperation>, OutboxStoreError> {
        match self.snapshot(|conn| Self::read(conn, id))? {
            Some(Stored::Readable(operation)) => Ok(Some(*operation)),
            Some(Stored::Unreadable) => Err(OutboxStoreError::Unreadable(id)),
            None => Ok(None),
        }
    }

    fn open_operations(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<PendingOperation>, OutboxStoreError> {
        self.snapshot(|conn| Self::open_operations_of(conn, wallet_id))
    }

    fn gate_holder(
        &self,
        wallet_id: WalletId,
        gates: &[Gate],
    ) -> Result<Option<(Gate, OperationId)>, OutboxStoreError> {
        self.snapshot(|conn| {
            for gate in gates {
                if let Some(holder) = Self::holder_of(conn, wallet_id, gate)? {
                    return Ok(Some((*gate, holder)));
                }
            }
            Ok(None)
        })
    }

    fn purge_wallet(&self, wallet_id: WalletId) -> Result<usize, OutboxStoreError> {
        self.with_conn(|conn| {
            // As a wallet's deletion does: the rows' pages are erased, not
            // only unlinked.
            raise_secure_delete_for_erase(conn, wallet_id);
            let purged = Self::write_on(conn, self.steady_synchronous, |tx| {
                purge_wallet_rows(tx, wallet_id).map_err(storage("purge"))
            });
            restore_secure_delete_steady_state(conn, wallet_id);
            purged
        })
    }
}

impl SqliteOutboxStore {
    /// Every row of the wallet, oldest first: a readable one as the record
    /// it is, an unreadable one by its plain columns.
    fn summaries_of(
        conn: &Connection,
        wallet_id: WalletId,
    ) -> Result<Vec<OperationSummary>, OutboxStoreError> {
        type Row = (
            Vec<u8>,
            i64,
            Vec<u8>,
            i64,
            Option<i64>,
            Option<i64>,
            bool,
            bool,
            i64,
            Option<i64>,
            i64,
            Option<i64>,
        );
        let rows: Vec<Row> = {
            let mut statement = conn
                .prepare_cached(
                    "SELECT op_id, kind, payload, state, state_height, state_detail, applied,
                            open, created_at, last_attempt_at, rebroadcasts, closed_at
                     FROM outbox_operations
                     WHERE wallet_id = ?1 ORDER BY created_at, op_id",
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
                        row.get(11)?,
                    ))
                })
                .map_err(storage("list operations"))?;
            rows.collect::<Result<_, _>>()
                .map_err(storage("list operations"))?
        };
        let time = |value: i64| u64::try_from(value).unwrap_or(0);
        let mut all = Vec::with_capacity(rows.len());
        for row in rows {
            let id = operation_id(&row.0)?;
            if let Some(Stored::Readable(operation)) = Self::read(conn, id)? {
                all.push(OperationSummary::of(&operation));
                continue;
            }
            let (_, kind, payload, state, state_height, state_detail, applied, open, ..) = row;
            let kind_tag = u16::try_from(kind).unwrap_or(u16::MAX);
            let state = (|| {
                OperationState::decode(StoredState {
                    tag: u8::try_from(state).ok()?,
                    height: match state_height {
                        Some(height) => Some(u64::try_from(height).ok()?),
                        None => None,
                    },
                    detail: match state_detail {
                        Some(detail) => Some(u32::try_from(detail).ok()?),
                        None => None,
                    },
                })
            })();
            all.push(OperationSummary {
                id,
                wallet_id,
                kind_tag,
                kind: OperationKind::decode(kind_tag, &payload),
                state,
                readable: false,
                applied,
                open,
                created_at: time(row.8),
                last_attempt_at: row.9.map(time),
                rebroadcasts: u32::try_from(row.10).unwrap_or(u32::MAX),
                closed_at: row.11.map(time),
            });
        }
        Ok(all)
    }

    fn open_operations_of(
        conn: &Connection,
        wallet_id: WalletId,
    ) -> Result<Vec<PendingOperation>, OutboxStoreError> {
        let ids: Vec<Vec<u8>> = {
            let mut statement = conn
                .prepare_cached(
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
            match Self::read(conn, operation_id(&id)?)? {
                Some(Stored::Readable(operation)) => open.push(*operation),
                // It keeps its intent key and its gates; a build that reads
                // it resolves it.
                Some(Stored::Unreadable) | None => {}
            }
        }
        Ok(open)
    }
}

/// Whether the wallet has pending operations.
pub(crate) fn wallet_has_rows(conn: &Connection, wallet_id: WalletId) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM outbox_operations WHERE wallet_id = ?1)",
        params![wallet_id.as_slice()],
        |row| row.get(0),
    )
}

/// Delete the wallet's pending operations, and with them their attempts and
/// gates; the number of operations removed.
pub(crate) fn purge_wallet_rows(conn: &Connection, wallet_id: WalletId) -> rusqlite::Result<usize> {
    conn.execute(
        "DELETE FROM outbox_operations WHERE wallet_id = ?1",
        params![wallet_id.as_slice()],
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};

    use super::*;

    fn settings(conn: &Connection) -> (i64, i64) {
        let read = |name| {
            conn.pragma_query_value(None, name, |row| row.get::<_, i64>(0))
                .expect("read pragma")
        };
        (read("synchronous"), read("fullfsync"))
    }

    fn connection_at(steady: Synchronous) -> Connection {
        let conn = Connection::open_in_memory().expect("open");
        conn.pragma_update(None, "synchronous", steady.pragma_value())
            .expect("set synchronous");
        conn
    }

    #[test]
    fn should_commit_at_synchronous_extra_with_fullfsync_on_and_put_both_back() {
        let mut conn = connection_at(Synchronous::Normal);

        let during =
            with_power_loss_durability(&mut conn, Synchronous::Normal, |conn| Ok(settings(conn)))
                .expect("the write");

        // 3 is EXTRA, 1 is NORMAL.
        assert_eq!(during, (3, 1));
        assert_eq!(settings(&conn), (1, 0));
    }

    /// A call in flight when the persister is dropped holds the connection,
    /// so a later call still finds it: it is the persister's mark that
    /// refuses that one.
    #[test]
    fn should_refuse_a_call_after_its_persister_closed_it_while_the_connection_lives() {
        let held_by_a_call_in_flight = Arc::new(Mutex::new(connection_at(Synchronous::Normal)));
        let store = SqliteOutboxStore {
            conn: Arc::downgrade(&held_by_a_call_in_flight),
            closed: AtomicBool::new(false),
            steady_synchronous: Synchronous::Normal,
        };

        store.close();

        assert!(matches!(
            store.get(OperationId([1; 16])),
            Err(OutboxStoreError::Storage(why)) if why.contains("closed")
        ));
    }

    #[test]
    fn should_put_the_settings_back_when_the_write_fails() {
        let mut conn = connection_at(Synchronous::Normal);

        let failed = with_power_loss_durability(&mut conn, Synchronous::Normal, |_| {
            Err::<(), _>(OutboxStoreError::Storage("refused".to_string()))
        });

        assert!(failed.is_err());
        assert_eq!(settings(&conn), (1, 0));
    }

    /// SQLite skips a pragma its authorizer ignores without an error, which
    /// is what a setting that silently does not take looks like.
    #[test]
    fn should_refuse_the_write_when_a_setting_silently_does_not_take() {
        for ignored in ["fullfsync", "synchronous"] {
            let mut conn = connection_at(Synchronous::Normal);
            conn.authorizer(Some(move |context: AuthContext<'_>| match context.action {
                AuthAction::Pragma {
                    pragma_name,
                    pragma_value: Some(_),
                } if pragma_name == ignored => Authorization::Ignore,
                _ => Authorization::Allow,
            }))
            .expect("set the authorizer");
            let mut ran = false;

            let refused = with_power_loss_durability(&mut conn, Synchronous::Normal, |_| {
                ran = true;
                Ok(())
            });

            assert!(
                matches!(&refused, Err(OutboxStoreError::Storage(why)) if why.contains("not be synced")),
                "{ignored}: {refused:?}"
            );
            assert!(!ran, "{ignored}");
            assert_eq!(settings(&conn), (1, 0), "{ignored}");
        }
    }

    #[test]
    fn should_raise_a_connection_that_runs_at_full_and_put_it_back() {
        let mut conn = connection_at(Synchronous::Full);

        let during =
            with_power_loss_durability(&mut conn, Synchronous::Full, |conn| Ok(settings(conn)))
                .expect("the write");

        // 3 is EXTRA, 2 is FULL.
        assert_eq!(during, (3, 1));
        assert_eq!(settings(&conn), (2, 0));
    }

    #[test]
    fn should_leave_a_connection_that_runs_at_extra_as_it_is() {
        let mut conn = connection_at(Synchronous::Extra);

        let during =
            with_power_loss_durability(&mut conn, Synchronous::Extra, |conn| Ok(settings(conn)))
                .expect("the write");

        // 3 is EXTRA.
        assert_eq!(during, (3, 1));
        assert_eq!(settings(&conn), (3, 0));
    }
}
