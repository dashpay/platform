//! File-backed [`ShieldedStore`] implementation.
//!
//! Persists the network-shared Orchard commitment tree and durable recovery tables
//! in a SQLite file while keeping per-subwallet notes and reservations in [`ShieldedState`].

use std::collections::BTreeSet;
use std::fmt;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::ErrorKind;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use dpp::serialization::{PlatformDeserializableTrusted, PlatformSerializable};
use dpp::state_transition::StateTransition;
use grovedb_commitment_tree::{ClientPersistentCommitmentTree, MerklePath, Position, Retention};
use rusqlite::{params, Connection, OptionalExtension, Params, Row, Transaction};
use thiserror::Error;
use tokio::sync::watch;

use super::activity::ShieldedActivityEntry;
use super::balance::ShieldedLocalAccountBalance;
use super::sql_helpers::ensure_columns;
use super::store::{
    delegate_shielded_store, PendingRedrive, PrivateContactPayment, PrivatePaymentEntry,
    PrivatePaymentRecord, PurgeScope, SavedPrivateContactPayment, ShieldedNote,
    ShieldedOutgoingNote, ShieldedState, ShieldedStore, SpendContext, StalePendingSpend,
    StoreEngine, SubwalletId, TreeAndRecoveryBackend,
};
pub(crate) use super::store::{raise_balance_change, BalanceChangeSignal};
use super::tip_recipients::{self, ConfirmedTipRecipient};
use super::token_pool::{self, TokenPoolConnection};
use crate::error::PlatformWalletError;
use crate::util::lock_unpoisoned;
use crate::wallet::platform_wallet::WalletId;

const PRIVATE_DOCUMENT_CREATE_KIND: &str = "private document create from shielded pool";

type JournalRow = ([u8; 32], Vec<u8>);

/// Error type for [`FileBackedShieldedStore`].
#[derive(Debug, Error)]
pub enum FileShieldedStoreError {
    /// SQLite or commitment-tree operation failed.
    #[error("{0}")]
    Storage(String),
    /// A durable recovery row cannot be interpreted safely; retained on disk.
    #[error("damaged shielded recovery record (account {account_index:?}): {reason}")]
    RecoveryCorrupted {
        account_index: Option<u32>,
        reason: String,
    },
    /// Another live store already owns the file at `path`.
    #[error("shielded store {} is already open in another live store", .path.display())]
    AlreadyOpen { path: PathBuf },
    /// `path` names a symlink rather than the database file itself.
    #[error("shielded store path {} is a symlink, not the database file", .path.display())]
    DatabasePathIsSymlink { path: PathBuf },
}

impl From<FileShieldedStoreError> for PlatformWalletError {
    fn from(error: FileShieldedStoreError) -> Self {
        match error {
            FileShieldedStoreError::Storage(message) => Self::ShieldedStoreError(message),
            FileShieldedStoreError::RecoveryCorrupted {
                account_index,
                reason,
            } => Self::ShieldedRecoveryCorrupted {
                account_index,
                reason,
            },
            error @ (FileShieldedStoreError::AlreadyOpen { .. }
            | FileShieldedStoreError::DatabasePathIsSymlink { .. }) => {
                Self::ShieldedStoreError(error.to_string())
            }
        }
    }
}

fn storage_err(context: &str, err: impl fmt::Display) -> FileShieldedStoreError {
    FileShieldedStoreError::Storage(format!("{context}: {err}"))
}

// ── SQLite commitment-tree & recovery backend ──────────────────────────

struct PendingSpendRow {
    note_spend_kind: Option<&'static str>,
    readable_wallet_id: Option<WalletId>,
    private_contact_payment: Option<SavedPrivateContactPayment>,
    decoded: Result<(SubwalletId, PendingRedrive, bool), FileShieldedStoreError>,
}

struct SqliteBackend {
    /// Commitment tree connection (WAL + `synchronous=NORMAL`).
    tree: Mutex<ClientPersistentCommitmentTree>,
    /// Canonical SQLite path retained for reopening after tree reset.
    path: PathBuf,
    max_checkpoints: usize,
    /// Recovery connection (WAL + `synchronous=FULL` + `fullfsync=ON`).
    pending_conn: Mutex<Connection>,
    balance_signal: BalanceChangeSignal,
    legacy_anchor_tree_bound: Option<u64>,
    /// Exclusive lock on `<path>.lock`. MUST be the last field so it drops
    /// only after both SQLite connections close.
    _owner_lock: Option<File>,
}

impl SqliteBackend {
    fn tree(&self) -> MutexGuard<'_, ClientPersistentCommitmentTree> {
        lock_unpoisoned(&self.tree)
    }

    fn pending_conn(&self) -> MutexGuard<'_, Connection> {
        lock_unpoisoned(&self.pending_conn)
    }

    fn exec(&self, ctx: &str, sql: &str, p: impl Params) -> Result<usize, FileShieldedStoreError> {
        self.pending_conn()
            .execute(sql, p)
            .map_err(|e| storage_err(ctx, e))
    }

    fn in_tx<T>(
        &self,
        ctx: &str,
        f: impl FnOnce(&Transaction<'_>) -> Result<T, FileShieldedStoreError>,
    ) -> Result<T, FileShieldedStoreError> {
        let mut conn = self.pending_conn();
        let tx = conn
            .transaction()
            .map_err(|e| storage_err(&format!("begin {ctx}"), e))?;
        let out = f(&tx)?;
        tx.commit()
            .map_err(|e| storage_err(&format!("commit {ctx}"), e))?;
        Ok(out)
    }

    /// Canonicalize parent directory and reject a symlink leaf so every spelling
    /// reaches the same sidecar lock.
    fn canonical_store_path(requested: &Path) -> Result<PathBuf, FileShieldedStoreError> {
        let name = requested.file_name().ok_or_else(|| {
            FileShieldedStoreError::Storage(format!(
                "shielded store path {} has no file name",
                requested.display()
            ))
        })?;
        let parent = requested
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let parent = parent.canonicalize().map_err(|e| {
            storage_err(
                &format!("resolve shielded store directory {}", parent.display()),
                e,
            )
        })?;
        let path = parent.join(name);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                Err(FileShieldedStoreError::DatabasePathIsSymlink {
                    path: requested.to_path_buf(),
                })
            }
            Ok(_) => Ok(path),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(path),
            Err(e) => Err(storage_err(
                &format!("inspect shielded store {}", path.display()),
                e,
            )),
        }
    }

    /// Acquire the non-blocking lifetime lock on `<path>.lock` (mode `0o600` on Unix).
    fn lock_owner(path: &Path, requested: &Path) -> Result<File, FileShieldedStoreError> {
        let mut lock_path = path.as_os_str().to_owned();
        lock_path.push(".lock");
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        options.mode(0o600);
        let display = Path::new(&lock_path).display();
        let lock = options
            .open(&lock_path)
            .map_err(|e| storage_err(&format!("open store lock {display}"), e))?;
        match lock.try_lock() {
            Ok(()) => Ok(lock),
            Err(TryLockError::WouldBlock) => Err(FileShieldedStoreError::AlreadyOpen {
                path: requested.to_path_buf(),
            }),
            Err(TryLockError::Error(e)) => Err(storage_err(&format!("lock store {display}"), e)),
        }
    }

    /// Open a SQLite connection in WAL mode. `full_sync` enables `synchronous=FULL` and
    /// `fullfsync=ON` for durable recovery tables; otherwise `synchronous=NORMAL`.
    fn open_sqlite_conn(
        path: &Path,
        full_sync: bool,
    ) -> Result<Connection, FileShieldedStoreError> {
        let conn = Connection::open(path).map_err(|e| storage_err("open sqlite", e))?;
        let sync = if full_sync { "FULL" } else { "NORMAL" };
        for (k, v) in [
            ("journal_mode", "WAL"),
            ("synchronous", sync),
            ("temp_store", "MEMORY"),
        ] {
            conn.pragma_update(None, k, v)
                .map_err(|e| storage_err(&format!("PRAGMA {k}={v}"), e))?;
        }
        if full_sync {
            conn.pragma_update(None, "fullfsync", "ON")
                .map_err(|e| storage_err("PRAGMA fullfsync=ON", e))?;
        }
        conn.busy_timeout(Duration::from_secs(5))
            .map_err(|e| storage_err("busy_timeout", e))?;
        Ok(conn)
    }

    fn init_recovery_schema(conn: &Connection) -> Result<(), FileShieldedStoreError> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS shielded_pending_spends (
                wallet_id     BLOB    NOT NULL,
                account_index INTEGER NOT NULL,
                activity_id   BLOB    NOT NULL,
                anchor        BLOB    NOT NULL,
                nullifiers    BLOB    NOT NULL,
                st_bytes      BLOB    NOT NULL,
                attempts      INTEGER NOT NULL DEFAULT 0,
                identity_nonce_finalized INTEGER NOT NULL DEFAULT 0,
                identity_user_abandoned  INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (wallet_id, account_index, activity_id)
            );
            CREATE TABLE IF NOT EXISTS shielded_private_payment_journal (
                wallet_id  BLOB NOT NULL,
                commitment BLOB NOT NULL,
                record     BLOB NOT NULL,
                PRIMARY KEY (wallet_id, commitment)
            );
            CREATE TABLE IF NOT EXISTS shielded_private_payment_journal_wallets (
                wallet_id BLOB NOT NULL PRIMARY KEY
            );
            CREATE TABLE IF NOT EXISTS shielded_store_meta (
                key   TEXT    NOT NULL PRIMARY KEY,
                value INTEGER NOT NULL
            );",
        )
        .map_err(|e| storage_err("create recovery schema", e))?;
        ensure_columns(
            conn,
            "shielded_pending_spends",
            &[
                ("identity_nonce_finalized", "INTEGER NOT NULL DEFAULT 0"),
                ("identity_user_abandoned", "INTEGER NOT NULL DEFAULT 0"),
                ("anchor_height", "INTEGER"),
                ("spend_context", "BLOB"),
                ("private_contact_payment", "BLOB"),
            ],
        )
        .map_err(|e| storage_err("upgrade pending schema", e))?;
        token_pool::create_tables(conn).map_err(|e| storage_err("create token pool tables", e))?;
        tip_recipients::create_table(conn)
            .map_err(|e| storage_err("create tip recipients table", e))
    }

    fn journal_rows(
        records: &[PrivatePaymentRecord],
    ) -> Result<Vec<JournalRow>, FileShieldedStoreError> {
        records
            .iter()
            .map(|r| {
                r.to_bytes().map(|b| (r.commitment, b)).ok_or_else(|| {
                    FileShieldedStoreError::Storage(
                        "a private payment's journal record spends no note, or too many"
                            .to_string(),
                    )
                })
            })
            .collect()
    }

    fn insert_journal_rows(
        tx: &Transaction<'_>,
        wallet_id: WalletId,
        rows: &[JournalRow],
        always_open: bool,
    ) -> Result<(), FileShieldedStoreError> {
        if rows.is_empty() && !always_open {
            return Ok(());
        }
        tx.execute(
            "INSERT OR IGNORE INTO shielded_private_payment_journal_wallets (wallet_id) VALUES (?1)",
            params![wallet_id.as_slice()],
        )
        .map_err(|e| storage_err("open payment journal", e))?;
        for (commitment, bytes) in rows {
            tx.execute(
                "INSERT OR REPLACE INTO shielded_private_payment_journal \
                 (wallet_id, commitment, record) VALUES (?1, ?2, ?3)",
                params![wallet_id.as_slice(), commitment.as_slice(), bytes],
            )
            .map_err(|e| storage_err("journal payment", e))?;
        }
        Ok(())
    }

    fn raise_largest_tree_size(&self, size: u64) -> Result<u64, FileShieldedStoreError> {
        let size = i64::try_from(size).map_err(|_| {
            FileShieldedStoreError::Storage(format!("tree size {size} past SQLite's integers"))
        })?;
        let conn = self.pending_conn();
        conn.execute(
            "INSERT INTO shielded_store_meta (key, value) VALUES ('largest_tree_size', ?1) \
             ON CONFLICT(key) DO UPDATE SET value = MAX(value, excluded.value)",
            params![size],
        )
        .map_err(|e| storage_err("raise largest tree size", e))?;
        let largest: i64 = conn
            .query_row(
                "SELECT value FROM shielded_store_meta WHERE key = 'largest_tree_size'",
                [],
                |r| r.get(0),
            )
            .map_err(|e| storage_err("read largest tree size", e))?;
        u64::try_from(largest).map_err(|_| FileShieldedStoreError::RecoveryCorrupted {
            account_index: None,
            reason: format!("a negative largest tree size {largest}"),
        })
    }

    /// Identify transition families funded strictly by shielded note nullifiers.
    /// Requires canonical round-trip serialization so trailing/corrupt bytes fail closed.
    fn non_identity_note_spend_kind(st_bytes: &[u8]) -> Option<&'static str> {
        let st = StateTransition::deserialize_from_bytes_trusted(st_bytes).ok()?;
        if st.serialize_to_bytes().ok()?.as_slice() != st_bytes {
            return None;
        }
        match st {
            StateTransition::ShieldedTransfer(_) => Some("shielded transfer"),
            StateTransition::Unshield(_) => Some("unshield"),
            StateTransition::ShieldedWithdrawal(_) => Some("shielded withdrawal"),
            StateTransition::IdentityCreateFromShieldedPool(_) => {
                Some("identity create from shielded pool")
            }
            StateTransition::IdentityTopUpFromShieldedPool(_) => {
                Some("identity top up from shielded pool")
            }
            StateTransition::PrivateDocumentCreateFromShieldedPool(_) => {
                Some(PRIVATE_DOCUMENT_CREATE_KIND)
            }
            StateTransition::TokenPurchaseFromShieldedPool(_) => {
                Some("token purchase from shielded pool")
            }
            StateTransition::TokenShieldedTransferWithShieldedFee(_) => {
                Some("token shielded transfer")
            }
            StateTransition::TokenUnshieldWithShieldedFee(_) => Some("token unshield"),
            _ => None,
        }
    }

    fn parse_pending_spend_row(row: &Row<'_>) -> PendingSpendRow {
        let classifiable_st_bytes = row.get::<_, Vec<u8>>(5).ok();
        let readable_wallet_id = row
            .get::<_, Vec<u8>>(0)
            .ok()
            .and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok());
        let private_contact_payment = match row.get::<_, Option<Vec<u8>>>(9) {
            Ok(None) => None,
            Ok(Some(b)) => Some(PrivateContactPayment::from_bytes(&b).map_or(
                SavedPrivateContactPayment::Unreadable,
                SavedPrivateContactPayment::Readable,
            )),
            Err(_) => Some(SavedPrivateContactPayment::Unreadable),
        };
        let anchor_height = row
            .get::<_, Option<i64>>(10)
            .ok()
            .flatten()
            .and_then(|h| u64::try_from(h).ok());
        let spend_context = match row.get::<_, Option<Vec<u8>>>(11) {
            Ok(None) => Ok(None),
            Ok(Some(b)) => SpendContext::from_bytes(&b).map(Some).ok_or(()),
            Err(_) => Err(()),
        };
        let note_spend_kind = classifiable_st_bytes
            .as_deref()
            .and_then(Self::non_identity_note_spend_kind);

        let decoded = (|| {
            let get_err = |e: rusqlite::Error| FileShieldedStoreError::RecoveryCorrupted {
                account_index: None,
                reason: format!("cannot decode recovery row: {e}"),
            };
            let wallet_bytes: Vec<u8> = row.get(0).map_err(get_err)?;
            let account_index: u32 = row.get(1).map_err(get_err)?;
            let act_bytes: Vec<u8> = row.get(2).map_err(get_err)?;
            let anchor_bytes: Vec<u8> = row.get(3).map_err(get_err)?;
            let nf_bytes: Vec<u8> = row.get(4).map_err(get_err)?;
            let st_bytes: Vec<u8> = row.get(5).map_err(get_err)?;
            let attempts: u32 = row.get(6).map_err(get_err)?;
            let finalized: i64 = row.get(7).map_err(get_err)?;
            let abandoned: i64 = row.get(8).map_err(get_err)?;

            let bad = |reason: &str| FileShieldedStoreError::RecoveryCorrupted {
                account_index: Some(account_index),
                reason: reason.to_owned(),
            };
            if !matches!(finalized, 0 | 1) || !matches!(abandoned, 0 | 1) {
                return Err(bad("invalid recovery-state flag"));
            }
            let (identity_nonce_finalized, identity_user_abandoned) =
                (finalized == 1, abandoned == 1);
            if !nf_bytes.is_empty() && (identity_nonce_finalized || identity_user_abandoned) {
                return Err(bad("identity recovery flags on a note-spend record"));
            }
            if !nf_bytes.is_empty()
                && matches!(
                    StateTransition::deserialize_from_bytes_trusted(&st_bytes),
                    Ok(StateTransition::ShieldFromIdentity(_))
                )
            {
                return Err(bad("identity debit contains note-spend nullifiers"));
            }
            if nf_bytes.is_empty() && note_spend_kind.is_some() {
                return Err(bad("note spend lists none of its nullifiers"));
            }
            let (Ok(wallet_id), Ok(activity_id), Ok(anchor)) = (
                <[u8; 32]>::try_from(wallet_bytes.as_slice()),
                <[u8; 32]>::try_from(act_bytes.as_slice()),
                <[u8; 32]>::try_from(anchor_bytes.as_slice()),
            ) else {
                return Err(bad("invalid wallet, activity, or anchor identifier width"));
            };
            let (chunks, rem) = nf_bytes.as_chunks::<32>();
            if !rem.is_empty() {
                return Err(bad("invalid nullifier width"));
            }
            let nullifiers = chunks.to_vec();
            let context_unreadable = spend_context.is_err();
            if context_unreadable && (note_spend_kind.is_none() || nullifiers.is_empty()) {
                return Err(bad("unreadable spend context"));
            }
            Ok((
                SubwalletId::new(wallet_id, account_index),
                PendingRedrive {
                    activity_id,
                    anchor,
                    nullifiers,
                    st_bytes,
                    attempts,
                    anchor_height,
                    identity_nonce_finalized,
                    identity_user_abandoned,
                    spend_context: spend_context.unwrap_or(None),
                },
                context_unreadable,
            ))
        })();

        PendingSpendRow {
            note_spend_kind,
            readable_wallet_id,
            private_contact_payment,
            decoded,
        }
    }

    /// Reload persisted [`PendingRedrive`] rows and reservations. Malformed possible identity
    /// debits fail closed without deleting rows; provable note-spend rows are retained and
    /// skipped (or quarantined when only `spend_context` is unreadable).
    fn rehydrate_pending_spends(
        &self,
        state: &mut ShieldedState,
    ) -> Result<(), FileShieldedStoreError> {
        let conn = self.pending_conn();
        let mut stmt = conn
            .prepare(
                "SELECT wallet_id, account_index, activity_id, anchor, nullifiers, st_bytes, \
                 attempts, identity_nonce_finalized, identity_user_abandoned, \
                 private_contact_payment, anchor_height, spend_context FROM shielded_pending_spends",
            )
            .map_err(|e| storage_err("prepare rehydrate", e))?;
        let rows = stmt
            .query_map([], |row| Ok(Self::parse_pending_spend_row(row)))
            .map_err(|e| storage_err("query rehydrate", e))?;

        for row in rows {
            let parsed = row.map_err(|e| FileShieldedStoreError::RecoveryCorrupted {
                account_index: None,
                reason: format!("cannot decode recovery row: {e}"),
            })?;
            let flags_contact = parsed.private_contact_payment.is_some()
                || parsed.note_spend_kind == Some(PRIVATE_DOCUMENT_CREATE_KIND);

            let (id, redrive, context_unreadable) = match parsed.decoded {
                Ok(v) => v,
                Err(error) => {
                    if let Some(kind) = parsed.note_spend_kind {
                        tracing::warn!(transition = kind, reason = %error, "retaining damaged note-spend recovery row");
                        state.unloaded_note_spends.insert(parsed.readable_wallet_id);
                        if flags_contact {
                            state
                                .unloaded_private_contact_payments
                                .insert(parsed.readable_wallet_id);
                        }
                        continue;
                    }
                    return Err(error);
                }
            };
            if context_unreadable {
                tracing::warn!(
                    account_index = id.account_index,
                    "quarantining note-spend row with unreadable spend context"
                );
                if flags_contact {
                    state
                        .unloaded_private_contact_payments
                        .insert(parsed.readable_wallet_id);
                }
            } else if let Some(payment) = parsed.private_contact_payment {
                state
                    .private_contact_payments
                    .insert((id, redrive.activity_id), payment);
            }
            state
                .sw_or_default(id)
                .restore_redrive(redrive, context_unreadable);
        }
        Ok(())
    }

    fn load_private_payment_journal(
        &self,
        state: &mut ShieldedState,
    ) -> Result<(), FileShieldedStoreError> {
        let conn = self.pending_conn();
        {
            let mut stmt = conn
                .prepare("SELECT wallet_id FROM shielded_private_payment_journal_wallets")
                .map_err(|e| storage_err("prepare journals", e))?;
            for w in stmt
                .query_map([], |r| r.get::<_, Vec<u8>>(0))
                .map_err(|e| storage_err("query journals", e))?
                .flatten()
            {
                if let Ok(wid) = <[u8; 32]>::try_from(w.as_slice()) {
                    state.private_payment_journals.insert(wid);
                }
            }
        }
        let mut stmt = conn
            .prepare("SELECT wallet_id, commitment, record FROM shielded_private_payment_journal")
            .map_err(|e| storage_err("prepare journal", e))?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, Vec<u8>>(0).ok(),
                    r.get::<_, Vec<u8>>(1).ok(),
                    r.get::<_, Vec<u8>>(2).ok(),
                ))
            })
            .map_err(|e| storage_err("query journal", e))?;
        for row in rows {
            let (wid, cm, rec) = row.map_err(|e| storage_err("read journal", e))?;
            let wid = wid.and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok());
            let decoded = wid.and_then(|w| {
                let cm = <[u8; 32]>::try_from(cm?.as_slice()).ok()?;
                let rec = PrivatePaymentRecord::from_bytes(&rec?)?;
                (rec.commitment == cm).then_some((w, rec))
            });
            match decoded {
                Some((w, rec)) => {
                    state
                        .private_payment_journal
                        .insert((w, rec.commitment), rec);
                }
                None => {
                    tracing::warn!("retaining unreadable private payment journal record");
                    state.unreadable_private_payment_journal.insert(wid);
                }
            }
        }
        Ok(())
    }
}

impl TreeAndRecoveryBackend for SqliteBackend {
    type Error = FileShieldedStoreError;

    fn storage_error(message: impl Into<String>) -> Self::Error {
        FileShieldedStoreError::Storage(message.into())
    }

    fn recovery_corrupted(account_index: Option<u32>, reason: impl Into<String>) -> Self::Error {
        FileShieldedStoreError::RecoveryCorrupted {
            account_index,
            reason: reason.into(),
        }
    }

    fn append_commitment(&mut self, cmx: &[u8; 32], marked: bool) -> Result<(), Self::Error> {
        let retention: Retention<u32> = if marked {
            Retention::Marked
        } else {
            Retention::Ephemeral
        };
        self.tree()
            .append(*cmx, retention)
            .map_err(|e| storage_err("append commitment", e))
    }

    fn checkpoint_tree(&mut self, checkpoint_id: u32) -> Result<(), Self::Error> {
        self.tree()
            .checkpoint(checkpoint_id)
            .map(|_| ())
            .map_err(|e| storage_err("checkpoint tree", e))
    }

    fn tree_anchor(&self) -> Result<[u8; 32], Self::Error> {
        self.tree()
            .anchor()
            .map(|a| a.to_bytes())
            .map_err(|e| storage_err("read tree anchor", e))
    }

    fn witness_at_depth(&self, pos: u64, depth: usize) -> Result<Option<MerklePath>, Self::Error> {
        let checkpoint: Option<Option<u64>> = {
            self.pending_conn()
                .query_row(
                    "SELECT position FROM commitment_tree_checkpoints \
                     ORDER BY checkpoint_id DESC LIMIT 1 OFFSET ?1",
                    [depth as i64],
                    |r| r.get::<_, Option<i64>>(0),
                )
                .optional()
                .map_err(|e| storage_err(&format!("read checkpoint at depth {depth}"), e))?
                .map(|c| c.map(|p| p as u64))
        };
        if !matches!(checkpoint, Some(Some(covered)) if pos <= covered) {
            let size = self.tree_size()?;
            if pos >= size {
                return Err(FileShieldedStoreError::Storage(format!(
                    "note position {pos} is not in the commitment tree (size {size})"
                )));
            }
            return Ok(None);
        }
        self.tree()
            .witness(Position::from(pos), depth)
            .map_err(|e| storage_err(&format!("witness({pos}, depth {depth})"), e))
    }

    fn tree_size(&self) -> Result<u64, Self::Error> {
        Ok(self
            .tree()
            .max_leaf_position()
            .map_err(|e| storage_err("read tree size", e))?
            .map_or(0, |p| u64::from(p) + 1))
    }

    fn reset_commitment_tree(&mut self) -> Result<(), Self::Error> {
        let size = self.tree_size()?;
        self.raise_largest_tree_size(size)?;
        let mut tree = self.tree();
        {
            let conn = Self::open_sqlite_conn(&self.path, false)?;
            conn.execute_batch(
                "DELETE FROM commitment_tree_checkpoint_marks_removed;
                 DELETE FROM commitment_tree_checkpoints;
                 DELETE FROM commitment_tree_shards;
                 DELETE FROM commitment_tree_cap;",
            )
            .map_err(|e| storage_err("reset commitment tree tables", e))?;
            // Flush DELETEs into the main db file so a SIGKILL after Clear cannot resurrect WAL frames.
            conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
                .map_err(|e| storage_err("checkpoint after tree reset", e))?;
        }
        let conn = Self::open_sqlite_conn(&self.path, false)?;
        *tree = ClientPersistentCommitmentTree::open(conn, self.max_checkpoints)
            .map_err(|e| storage_err("reopen commitment tree", e))?;
        Ok(())
    }

    fn legacy_anchor_tree_bound(&self) -> Option<u64> {
        self.legacy_anchor_tree_bound
    }

    fn note_spend_scan_height(&mut self, height: u64) -> Result<(), Self::Error> {
        token_pool::raise_sweep_height(&self.pending_conn(), height)
            .map(|_| ())
            .map_err(|e| FileShieldedStoreError::Storage(e.to_string()))
    }

    fn persist_redrive_and_journal(
        &self,
        id: SubwalletId,
        redrive: &PendingRedrive,
        payment: Option<PrivateContactPayment>,
        records: &[PrivatePaymentRecord],
    ) -> Result<(), Self::Error> {
        let journal_rows = Self::journal_rows(records)?;
        let spend_context = match redrive.spend_context {
            Some(ctx) => Some(
                ctx.to_bytes()
                    .ok_or_else(|| {
                        FileShieldedStoreError::Storage(
                            "the spend's protocol context has no stored form".to_string(),
                        )
                    })?
                    .to_vec(),
            ),
            None => None,
        };
        let nullifier_blob: Vec<u8> = redrive.nullifiers.iter().flatten().copied().collect();
        self.in_tx("redrive", |tx| {
            tx.execute(
                "INSERT OR REPLACE INTO shielded_pending_spends \
                 (wallet_id, account_index, activity_id, anchor, nullifiers, st_bytes, attempts, \
                  identity_nonce_finalized, identity_user_abandoned, private_contact_payment, \
                  anchor_height, spend_context) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    id.wallet_id.as_slice(),
                    id.account_index,
                    redrive.activity_id.as_slice(),
                    redrive.anchor.as_slice(),
                    nullifier_blob,
                    redrive.st_bytes,
                    redrive.attempts,
                    redrive.identity_nonce_finalized,
                    redrive.identity_user_abandoned,
                    payment.map(|p| p.to_bytes().to_vec()),
                    redrive.anchor_height.and_then(|h| i64::try_from(h).ok()),
                    spend_context,
                ],
            )
            .map_err(|e| storage_err("persist redrive", e))?;
            tx.execute(
                "UPDATE shielded_token_pool_notes SET record_saved = 1 \
                 WHERE wallet_id = ?1 AND account_index = ?2 AND reserved_by = ?3",
                params![
                    id.wallet_id.as_slice(),
                    id.account_index,
                    redrive.activity_id.as_slice()
                ],
            )
            .map_err(|e| storage_err("mark token hold saved", e))?;
            Self::insert_journal_rows(tx, id.wallet_id, &journal_rows, false)
        })
    }

    fn persist_redrive_attempts(
        &self,
        id: SubwalletId,
        act: &[u8; 32],
        n: u32,
    ) -> Result<(), Self::Error> {
        self.exec(
            "bump redrive attempts",
            "UPDATE shielded_pending_spends SET attempts = ?4 \
             WHERE wallet_id = ?1 AND account_index = ?2 AND activity_id = ?3",
            params![id.wallet_id.as_slice(), id.account_index, act.as_slice(), n],
        )?;
        Ok(())
    }

    fn persist_anchor_height(
        &self,
        id: SubwalletId,
        acts: &[[u8; 32]],
        height: u64,
    ) -> Result<bool, Self::Error> {
        let Ok(durable_height) = i64::try_from(height) else {
            return Ok(false);
        };
        if !acts.is_empty() {
            self.in_tx("anchor height", |tx| {
                for act in acts {
                    tx.execute(
                        "UPDATE shielded_pending_spends SET anchor_height = ?4 \
                         WHERE wallet_id = ?1 AND account_index = ?2 AND activity_id = ?3 \
                         AND anchor_height IS NULL",
                        params![
                            id.wallet_id.as_slice(),
                            id.account_index,
                            act.as_slice(),
                            durable_height
                        ],
                    )
                    .map_err(|e| storage_err("note anchor height", e))?;
                }
                Ok(())
            })?;
        }
        Ok(true)
    }

    fn delete_redrive_row(&self, id: SubwalletId, act: &[u8; 32]) -> Result<(), Self::Error> {
        self.exec(
            "delete redrive row by activity",
            "DELETE FROM shielded_pending_spends \
             WHERE wallet_id = ?1 AND account_index = ?2 AND activity_id = ?3",
            params![id.wallet_id.as_slice(), id.account_index, act.as_slice()],
        )?;
        Ok(())
    }

    fn delete_redrive_rows_containing(
        &self,
        id: SubwalletId,
        nf: &[u8; 32],
    ) -> Result<(), Self::Error> {
        let conn = self.pending_conn();
        let rows: Vec<(Vec<u8>, Vec<u8>)> = {
            let mut stmt = conn
                .prepare("SELECT activity_id, nullifiers FROM shielded_pending_spends WHERE wallet_id = ?1 AND account_index = ?2")
                .map_err(|e| storage_err("prepare redrive lookup", e))?;
            let out = stmt
                .query_map(params![id.wallet_id.as_slice(), id.account_index], |r| {
                    Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?))
                })
                .map_err(|e| storage_err("query redrive lookup", e))?
                .collect::<Result<_, _>>()
                .map_err(|e| storage_err("read redrive lookup", e))?;
            out
        };
        for (act, nfs) in rows {
            if nfs.as_chunks::<32>().0.contains(nf) {
                conn.execute(
                    "DELETE FROM shielded_pending_spends WHERE wallet_id = ?1 AND account_index = ?2 AND activity_id = ?3",
                    params![id.wallet_id.as_slice(), id.account_index, act],
                )
                .map_err(|e| storage_err("delete redrive row", e))?;
            }
        }
        Ok(())
    }

    fn persist_private_payment_journal(
        &self,
        wallet_id: WalletId,
        records: &[PrivatePaymentRecord],
    ) -> Result<(), Self::Error> {
        let rows = Self::journal_rows(records)?;
        self.in_tx("journal", |tx| {
            Self::insert_journal_rows(tx, wallet_id, &rows, true)
        })
    }

    fn delete_private_payment_journal_entry(
        &self,
        wallet_id: WalletId,
        commitment: &[u8; 32],
    ) -> Result<(), Self::Error> {
        self.exec(
            "discharge payment",
            "DELETE FROM shielded_private_payment_journal WHERE wallet_id = ?1 AND commitment = ?2",
            params![wallet_id.as_slice(), commitment.as_slice()],
        )?;
        Ok(())
    }

    fn retire_undelivered_spend(
        &self,
        id: SubwalletId,
        act: &[u8; 32],
        commitments: &[[u8; 32]],
    ) -> Result<bool, Self::Error> {
        self.in_tx("retirement", |tx| {
            let retired = tx
                .execute(
                    "DELETE FROM shielded_pending_spends \
                     WHERE wallet_id = ?1 AND account_index = ?2 AND activity_id = ?3 AND attempts = 0",
                    params![id.wallet_id.as_slice(), id.account_index, act.as_slice()],
                )
                .map_err(|e| storage_err("retire redrive", e))?;
            if retired != 1 {
                return Ok(false);
            }
            for c in commitments {
                tx.execute(
                    "DELETE FROM shielded_private_payment_journal WHERE wallet_id = ?1 AND commitment = ?2",
                    params![id.wallet_id.as_slice(), c.as_slice()],
                )
                .map_err(|e| storage_err("discharge retired payment", e))?;
            }
            Ok(true)
        })
    }

    fn purge_recovery(&self, scope: PurgeScope) -> Result<(), Self::Error> {
        let mut conn = self.pending_conn();
        match scope {
            PurgeScope::Wallet(wallet_id) => {
                {
                    let tx = conn
                        .transaction()
                        .map_err(|e| storage_err("begin wallet purge", e))?;
                    tx.execute(
                        "DELETE FROM shielded_pending_spends WHERE wallet_id = ?1",
                        params![wallet_id.as_slice()],
                    )
                    .map_err(|e| storage_err("purge pending spends for wallet", e))?;
                    tip_recipients::purge_wallet(&tx, wallet_id)
                        .map_err(|e| storage_err("purge tip recipients for wallet", e))?;
                    tx.commit()
                        .map_err(|e| storage_err("commit wallet purge", e))?;
                }
                token_pool::purge_wallet(&mut conn, wallet_id)
                    .map_err(|e| storage_err("purge token pools for wallet", e))
            }
            PurgeScope::Subwallet(id) => {
                conn.execute(
                    "DELETE FROM shielded_pending_spends \
                     WHERE wallet_id = ?1 AND account_index = ?2 AND length(nullifiers) > 0",
                    params![id.wallet_id.as_slice(), id.account_index],
                )
                .map_err(|e| storage_err("purge pending spends for subwallet", e))?;
                token_pool::purge_subwallet(&mut conn, id)
                    .map_err(|e| storage_err("purge token pools for subwallet", e))
            }
            PurgeScope::All => {
                conn.execute("DELETE FROM shielded_pending_spends", [])
                    .map_err(|e| storage_err("purge all pending spends", e))?;
                token_pool::purge_all(&mut conn)
                    .map_err(|e| storage_err("purge all token pools", e))
            }
        }
    }
}

// ── FileBackedShieldedStore ────────────────────────────────────────────

/// File-backed [`ShieldedStore`]: SQLite-persisted commitment tree and recovery
/// tables paired with in-memory per-subwallet notes and reservations.
pub struct FileBackedShieldedStore {
    engine: StoreEngine<SqliteBackend>,
}

impl TokenPoolConnection for FileBackedShieldedStore {
    fn with_token_pool_conn<T>(
        &self,
        f: impl FnOnce(&mut Connection) -> Result<T, PlatformWalletError>,
    ) -> Result<T, PlatformWalletError> {
        f(&mut self.engine.backend.pending_conn())
    }
}

impl FileBackedShieldedStore {
    /// Open or create a shielded store at `path`, taking an exclusive lifetime lock
    /// on `<path>.lock` (refuses symlink leaf paths and concurrent live opens).
    pub fn open_path(
        path: impl AsRef<Path>,
        max_checkpoints: usize,
    ) -> Result<Self, FileShieldedStoreError> {
        let requested = path.as_ref();
        let path = SqliteBackend::canonical_store_path(requested)?;
        let owner_lock = SqliteBackend::lock_owner(&path, requested)?;
        Self::open_canonical(path, Some(owner_lock), max_checkpoints)
    }

    #[cfg(test)]
    pub(crate) fn open_file_view(
        path: impl AsRef<Path>,
        max_checkpoints: usize,
    ) -> Result<Self, FileShieldedStoreError> {
        let path = SqliteBackend::canonical_store_path(path.as_ref())?;
        Self::open_canonical(path, None, max_checkpoints)
    }

    fn open_canonical(
        path: PathBuf,
        owner_lock: Option<File>,
        max_checkpoints: usize,
    ) -> Result<Self, FileShieldedStoreError> {
        let tree_conn = SqliteBackend::open_sqlite_conn(&path, false)?;
        let tree = ClientPersistentCommitmentTree::open(tree_conn, max_checkpoints)
            .map_err(|e| storage_err("open commitment tree", e))?;
        let pending_conn = SqliteBackend::open_sqlite_conn(&path, true)?;
        SqliteBackend::init_recovery_schema(&pending_conn)?;

        let balance_signal = Arc::new(watch::Sender::new(0));
        let mut backend = SqliteBackend {
            tree: Mutex::new(tree),
            path,
            max_checkpoints,
            pending_conn: Mutex::new(pending_conn),
            balance_signal: Arc::clone(&balance_signal),
            legacy_anchor_tree_bound: None,
            _owner_lock: owner_lock,
        };
        let size = backend.tree_size()?;
        let largest = backend.raise_largest_tree_size(size)?;
        backend.legacy_anchor_tree_bound = (largest > 0).then_some(largest);

        let mut state = ShieldedState::with_balance_signal(balance_signal);
        backend.rehydrate_pending_spends(&mut state)?;
        backend.load_private_payment_journal(&mut state)?;
        Ok(Self {
            engine: StoreEngine::new(state, backend),
        })
    }

    pub(crate) fn confirmed_tip_recipient(
        &self,
        wallet_id: WalletId,
        label: &str,
    ) -> Result<Option<ConfirmedTipRecipient>, FileShieldedStoreError> {
        let conn = self.engine.backend.pending_conn();
        let Some((identity_id, address)) = tip_recipients::confirmed(&conn, wallet_id, label)
            .map_err(|e| storage_err("read tip recipient", e))?
        else {
            return Ok(None);
        };
        match (
            <[u8; 32]>::try_from(identity_id.as_slice()),
            <[u8; 43]>::try_from(address.as_slice()),
        ) {
            (Ok(id), Ok(addr)) => Ok(Some((id, addr))),
            _ => Err(FileShieldedStoreError::RecoveryCorrupted {
                account_index: None,
                reason: "a confirmed tip recipient does not read back".to_owned(),
            }),
        }
    }

    pub(crate) fn confirm_tip_recipient(
        &mut self,
        wallet_id: WalletId,
        label: &str,
        recipient: &ConfirmedTipRecipient,
    ) -> Result<(), FileShieldedStoreError> {
        tip_recipients::confirm(
            &self.engine.backend.pending_conn(),
            wallet_id,
            label,
            recipient,
        )
        .map_err(|e| storage_err("save tip recipient", e))
    }

    pub(crate) fn has_unloaded_note_spends(&self, wallet_id: WalletId) -> bool {
        self.engine.state.has_unloaded_note_spends(wallet_id)
    }

    pub(crate) fn balance_change_signal(&self) -> BalanceChangeSignal {
        Arc::clone(&self.engine.backend.balance_signal)
    }

    pub(super) fn local_account_balance(
        &self,
        id: SubwalletId,
    ) -> Result<ShieldedLocalAccountBalance, FileShieldedStoreError> {
        self.engine.state.local_account_balance(id).ok_or_else(|| {
            FileShieldedStoreError::Storage("spendable shielded balance exceeds u64".into())
        })
    }

    pub(super) fn restore_balance_metadata(
        &mut self,
        id: SubwalletId,
        index: u64,
        has_sync: bool,
        has_notes: bool,
    ) {
        self.engine
            .state
            .restore_balance_metadata(id, index, has_sync, has_notes);
    }

    pub(super) fn forget_scan_evidence(&mut self) {
        self.engine.state.forget_scan_evidence();
    }
}

delegate_shielded_store!(FileBackedShieldedStore, FileShieldedStoreError);

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::env;
    #[cfg(unix)]
    use std::os::unix::fs::{symlink, PermissionsExt};

    use dpp::platform_value::BinaryData;
    use dpp::prelude::Identifier;
    use dpp::shielded::SerializedAction;
    use dpp::state_transition::private_document_create_from_shielded_pool_transition::methods::PrivateDocumentCreateFromShieldedPoolTransitionMethodsV0;
    use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
    use dpp::state_transition::shield_from_identity_transition::v0::ShieldFromIdentityTransitionV0;
    use dpp::state_transition::shielded_transfer_transition::v0::ShieldedTransferTransitionV0;
    use dpp::version::PlatformVersion;
    use grovedb_commitment_tree::ExtractedNoteCommitment;
    use rusqlite::OpenFlags;
    use tempfile::TempDir;

    use super::super::note_selection::ShieldedFeeKind;
    use super::super::test_kit::{note, open_file_store, redrive};
    use super::*;

    const BASE_CORRUPTIONS: &[&str] = &[
        "wallet_id = x'01'",
        "activity_id = x'01'",
        "anchor = x'01'",
        "nullifiers = x'01'",
        "account_index = -1",
        "identity_nonce_finalized = 2",
        "identity_user_abandoned = -1",
        "identity_user_abandoned = 1, nullifiers = zeroblob(32)",
    ];

    fn temp_store() -> (TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("tree.sqlite");
        (dir, path)
    }

    fn open(path: &Path) -> FileBackedShieldedStore {
        FileBackedShieldedStore::open_path(path, 100).expect("open store")
    }

    fn set_pending(path: &Path, assignment: &str) {
        let sql = format!("UPDATE shielded_pending_spends SET {assignment}");
        Connection::open(path).unwrap().execute(&sql, []).unwrap();
    }

    fn save_nf(s: &mut FileBackedShieldedStore, id: SubwalletId, nf: [u8; 32], value: u64) {
        let mut n = note(u64::from(nf[0]), value, nf[0]);
        n.nullifier = nf;
        s.save_note(id, &n).unwrap();
    }

    fn mk_rec(act: u8, nf: u8) -> PendingRedrive {
        redrive([act; 32], [2; 32], vec![[nf; 32]], vec![0xAB; 96])
    }

    fn doc_redrive(act: u8, cm: u8, nfs: Vec<[u8; 32]>) -> PendingRedrive {
        redrive(
            [act; 32],
            [0x22; 32],
            nfs,
            private_document_create_bytes(cm),
        )
    }

    fn try_open(path: &Path) -> Result<FileBackedShieldedStore, FileShieldedStoreError> {
        FileBackedShieldedStore::open_path(path, 100)
    }

    fn row_count(path: &Path, table: &str) -> u32 {
        Connection::open(path)
            .unwrap()
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }

    fn sample_payment() -> PrivateContactPayment {
        PrivateContactPayment {
            sender: [0xB1; 32],
            recipient: [0xA1; 32],
            account_reference: 7,
        }
    }

    fn arm_contact(
        s: &mut FileBackedShieldedStore,
        id: SubwalletId,
        r: PendingRedrive,
        cm: [u8; 32],
    ) {
        s.arm_private_contact_payment(
            id,
            r,
            sample_payment(),
            &[PrivatePaymentEntry::for_commitment(cm)],
            0,
            None,
        )
        .unwrap();
    }

    fn contact_keys(s: &FileBackedShieldedStore) -> Vec<(SubwalletId, [u8; 32])> {
        s.engine
            .state
            .private_contact_payments
            .keys()
            .copied()
            .collect()
    }

    fn contacts_for(
        s: &FileBackedShieldedStore,
        w: WalletId,
    ) -> Vec<(PendingRedrive, PrivateContactPayment)> {
        s.private_contact_redrives_for_wallet(w).unwrap()
    }

    fn assert_corrupted<T>(res: Result<T, FileShieldedStoreError>) {
        assert!(matches!(
            res,
            Err(FileShieldedStoreError::RecoveryCorrupted { .. })
        ));
    }

    fn note_transfer_bytes(anchor: [u8; 32]) -> Vec<u8> {
        StateTransition::from(ShieldedTransferTransitionV0 {
            actions: vec![],
            value_balance: 1_000,
            anchor,
            proof: vec![],
            binding_signature: [0; 64],
        })
        .serialize_to_bytes()
        .unwrap()
    }

    fn identity_shield_bytes(anchor: [u8; 32]) -> Vec<u8> {
        StateTransition::from(ShieldFromIdentityTransitionV0 {
            identity_id: [0xB1; 32].into(),
            amount: 1_000,
            actions: vec![],
            anchor,
            proof: vec![],
            binding_signature: [0; 64],
            nonce: 7,
            user_fee_increase: 0,
            signature_public_key_id: 1,
            signature: BinaryData::new(vec![]),
        })
        .serialize_to_bytes()
        .unwrap()
    }

    fn private_document_create_bytes(commitment: u8) -> Vec<u8> {
        let action = SerializedAction {
            nullifier: [1; 32],
            rk: [2; 32],
            cmx: [3; 32],
            encrypted_note: vec![4; 216],
            cv_net: [5; 32],
            spend_auth_sig: [6; 64],
        };
        let mut entry = vec![commitment; 32];
        entry.extend_from_slice(&[0; 557]);
        PrivateDocumentCreateFromShieldedPoolTransition::try_from_bundle(
            Identifier::from([0x44; 32]),
            "privateContactRequest".to_string(),
            vec![BinaryData::new(entry)],
            vec![action.clone(), action],
            0,
            [7; 32],
            vec![8; 64],
            [9; 64],
            PlatformVersion::latest(),
        )
        .unwrap()
        .serialize_to_bytes()
        .unwrap()
    }

    fn append_leaves(s: &mut FileBackedShieldedStore, start: u8, count: u8) {
        for i in 0..count {
            let mut cmx = [0u8; 32];
            cmx[0] = start + i;
            s.append_commitment(&cmx, true).unwrap();
        }
    }

    fn assert_already_open<T>(res: Result<T, FileShieldedStoreError>, path: &Path) {
        assert!(matches!(res, Err(FileShieldedStoreError::AlreadyOpen { path: p }) if p == path));
    }

    #[cfg(unix)]
    fn assert_symlink_refused<T>(res: Result<T, FileShieldedStoreError>, path: &Path) {
        assert!(
            matches!(res, Err(FileShieldedStoreError::DatabasePathIsSymlink { path: p }) if p == path)
        );
    }

    #[cfg(unix)]
    fn relative_to_cwd(path: &Path) -> PathBuf {
        let cwd = env::current_dir().unwrap();
        let mut rel = PathBuf::new();
        for _ in cwd.components().skip(1) {
            rel.push("..");
        }
        rel.join(path.strip_prefix("/").unwrap())
    }

    #[test]
    fn redrive_roundtrip_rehydration_and_resolution() {
        let (_dir, path) = temp_store();
        let id = SubwalletId::new([7; 32], 0);
        let rec = redrive([1; 32], [2; 32], vec![[3; 32], [4; 32]], vec![0xAB; 96]);
        let guard = redrive([5; 32], [2; 32], vec![], vec![0xCD; 32]);
        {
            let mut s = open(&path);
            s.arm_redrive(id, rec.clone()).unwrap();
            s.arm_redrive(id, guard.clone()).unwrap();
            assert_eq!(s.bump_redrive_attempts(id, &rec.activity_id).unwrap(), 1);
        }
        {
            let mut s = open(&path);
            let got = s.pending_redrives(id).unwrap();
            let loaded = got
                .iter()
                .find(|r| r.activity_id == rec.activity_id)
                .unwrap();
            assert_eq!(
                (got.len(), loaded.attempts, &loaded.st_bytes),
                (2, 1, &rec.st_bytes)
            );
            assert!(got.contains(&guard));
            assert_eq!(s.stale_pending_spends(id).unwrap().len(), 2);
            assert!(s.clear_pending(id, &[3; 32]).unwrap());
            assert_eq!(s.pending_redrives(id).unwrap(), vec![guard.clone()]);
        }
        let s = open(&path);
        assert_eq!(s.pending_redrives(id).unwrap(), vec![guard]);
        assert!(s.stale_pending_spends(id).unwrap().is_empty());
    }

    #[test]
    fn should_keep_and_evict_private_contact_payments_with_their_records() {
        let (_dir, path) = temp_store();
        let (wallet_id, id, other) = (
            [0x5A; 32],
            SubwalletId::new([0x5A; 32], 0),
            SubwalletId::new([0x5D; 32], 0),
        );
        {
            let mut s = open(&path);
            arm_contact(&mut s, id, mk_rec(1, 3), [0xC1; 32]);
            s.arm_redrive(id, mk_rec(4, 6)).unwrap();
            s.bump_redrive_attempts(id, &[1; 32]).unwrap();
        }
        {
            let mut s = open(&path);
            let listed = contacts_for(&s, wallet_id);
            assert_eq!(listed.len(), 1);
            assert_eq!(listed[0].0.activity_id, [1; 32]);
            assert_eq!(listed[0].0.attempts, 1);
            assert_eq!(listed[0].1, sample_payment());
            assert!(contacts_for(&s, [0x5B; 32]).is_empty());
            assert!(s.clear_pending(id, &[3; 32]).unwrap());
            assert!(contacts_for(&s, wallet_id).is_empty());
            assert!(contact_keys(&s).is_empty());
        }
        let mut s = open(&path);
        assert_eq!(s.pending_redrives(id).unwrap().len(), 1);
        save_nf(&mut s, id, [11; 32], 1);

        arm_contact(&mut s, id, mk_rec(1, 11), [1; 32]);
        s.mark_spent(id, &[11; 32]).unwrap();
        assert!(contact_keys(&s).is_empty());

        arm_contact(&mut s, id, mk_rec(2, 12), [2; 32]);
        s.clear_redrive(id, &[2; 32]).unwrap();
        assert!(contact_keys(&s).is_empty());

        arm_contact(&mut s, id, mk_rec(3, 13), [3; 32]);
        arm_contact(&mut s, other, mk_rec(4, 14), [4; 32]);
        s.purge_subwallet(id).unwrap();
        assert_eq!(contact_keys(&s), vec![(other, [4; 32])]);
        arm_contact(&mut s, id, mk_rec(5, 15), [5; 32]);
        s.purge_wallet(wallet_id).unwrap();
        assert_eq!(contact_keys(&s), vec![(other, [4; 32])]);
        s.purge_all_subwallets().unwrap();
        assert!(contact_keys(&s).is_empty());
    }

    #[test]
    fn should_upgrade_old_redrive_schema_and_preserve_finalized_guard_on_reopen() {
        let (_dir, path) = temp_store();
        let id = SubwalletId::new([0x91; 32], 2);
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE shielded_pending_spends (
                    wallet_id BLOB NOT NULL, account_index INTEGER NOT NULL,
                    activity_id BLOB NOT NULL, anchor BLOB NOT NULL, nullifiers BLOB NOT NULL,
                    st_bytes BLOB NOT NULL, attempts INTEGER NOT NULL DEFAULT 0,
                    PRIMARY KEY(wallet_id, account_index, activity_id));",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO shielded_pending_spends VALUES (?1, 2, ?2, ?3, ?4, ?5, 0)",
                params![
                    id.wallet_id.as_slice(),
                    [0x12u8; 32].as_slice(),
                    [0x23u8; 32].as_slice(),
                    Vec::<u8>::new(),
                    vec![0x34u8; 24]
                ],
            )
            .unwrap();
        }
        {
            let mut s = open(&path);
            let mut rec = s.pending_redrives(id).unwrap().remove(0);
            assert!(
                !rec.identity_nonce_finalized
                    && !rec.identity_user_abandoned
                    && rec.spend_context.is_none()
            );
            rec.identity_nonce_finalized = true;
            rec.identity_user_abandoned = true;
            s.arm_redrive(id, rec).unwrap();
        }
        let recs = open(&path).pending_redrives(id).unwrap();
        assert_eq!(recs.len(), 1);
        assert!(recs[0].identity_nonce_finalized && recs[0].identity_user_abandoned);
    }

    #[test]
    fn should_fail_closed_on_corrupt_or_ambiguous_recovery_rows_without_deleting_them() {
        type CorruptRecoveryCase<'a> = (Vec<[u8; 32]>, Vec<u8>, &'a str);

        let mut trailing = note_transfer_bytes([0xF1; 32]);
        trailing.push(0xFF);
        let mut cases: Vec<CorruptRecoveryCase<'_>> = BASE_CORRUPTIONS
            .iter()
            .chain(&["st_bytes = 'not a blob'"])
            .map(|&sql| (vec![], vec![4; 32], sql))
            .collect();
        cases.push((
            vec![],
            identity_shield_bytes([0xC1; 32]),
            "nullifiers = zeroblob(32)",
        ));
        cases.push((vec![[0xC2; 32]], trailing, "wallet_id = x'01'"));

        for (nfs, st, sql) in cases {
            let (_dir, path) = temp_store();
            let rec = redrive([2; 32], [3; 32], nfs, st);
            open(&path)
                .arm_redrive(SubwalletId::new([1; 32], 2), rec)
                .unwrap();
            set_pending(&path, sql);
            let err = try_open(&path)
                .err()
                .unwrap_or_else(|| panic!("must reject {sql}"));
            assert!(matches!(
                PlatformWalletError::from(err),
                PlatformWalletError::ShieldedRecoveryCorrupted { .. }
            ));
            assert_eq!(row_count(&path, "shielded_pending_spends"), 1);
        }
    }

    #[test]
    fn should_keep_spend_context_across_reopen_and_quarantine_unreadable_ones() {
        let (_dir, path) = temp_store();
        let id = SubwalletId::new([0x6C; 32], 0);
        let st = note_transfer_bytes([0x53; 32]);
        let saved: Vec<PendingRedrive> = [
            ShieldedFeeKind::Base,
            ShieldedFeeKind::Unshield,
            ShieldedFeeKind::Withdrawal,
            ShieldedFeeKind::IdentityTopUp,
            ShieldedFeeKind::IdentityCreate { num_keys: 3 },
        ]
        .into_iter()
        .enumerate()
        .map(|(i, fee_kind)| {
            let a = i as u8 + 1;
            let mut r = redrive([a; 32], [0x53; 32], vec![[a ^ 0xFF; 32]], st.clone());
            r.anchor_height = Some(5);
            r.spend_context = Some(SpendContext {
                operation_version: 13,
                network_version: i.is_multiple_of(2).then_some(14),
                fee_kind,
                planned_fee: 168_934_000 + i as u64,
            });
            r
        })
        .collect();
        {
            let mut s = open(&path);
            for r in &saved {
                s.arm_redrive(id, r.clone()).unwrap();
            }
        }
        {
            let mut got = open(&path).pending_redrives(id).unwrap();
            got.sort_by_key(|r| r.activity_id);
            assert_eq!(got, saved);
        }
        for damaged in ["x'02000000000000000000000000000000000000000000'", "x'01'"] {
            set_pending(&path, &format!("spend_context = {damaged}"));
            let mut s = open(&path);
            assert!(s.pending_redrives(id).unwrap().is_empty());
            for r in &saved {
                save_nf(&mut s, id, r.nullifiers[0], 10);
            }
            assert!(s.get_unspent_notes(id).unwrap().is_empty());
            assert_eq!(s.spendable_balance(id).unwrap(), 0);
            assert_eq!(s.stale_pending_spends(id).unwrap().len(), saved.len());
            drop(s);
            assert!(open(&path).pending_redrives(id).unwrap().is_empty());
            let count = row_count(&path, "shielded_pending_spends");
            assert_eq!(count, saved.len() as u32);
        }
        let mut s = open(&path);
        save_nf(&mut s, id, saved[0].nullifiers[0], 10);
        s.mark_spent(id, &saved[0].nullifiers[0]).unwrap();
        let remaining = row_count(&path, "shielded_pending_spends");
        assert_eq!(remaining, saved.len() as u32 - 1);
    }

    #[test]
    fn should_fail_restoring_wallet_with_unreadable_or_damaged_private_contact_association() {
        let (_dir, path) = temp_store();
        let (wallet_id, id) = ([0x6A; 32], SubwalletId::new([0x6A; 32], 0));
        let mut rec = redrive(
            [0x11; 32],
            [0x52; 32],
            vec![[0x13; 32]],
            note_transfer_bytes([0x52; 32]),
        );
        rec.anchor_height = Some(5);

        arm_contact(&mut open(&path), id, rec.clone(), [0xC2; 32]);
        set_pending(&path, "private_contact_payment = x'01'");
        {
            let mut s = open(&path);
            assert_corrupted(s.private_contact_redrives_for_wallet(wallet_id));
            assert_eq!(s.pending_redrives(id).unwrap(), vec![rec.clone()]);
            assert!(contacts_for(&s, [0x6B; 32]).is_empty());
            s.clear_redrive(id, &rec.activity_id).unwrap();
            assert!(contacts_for(&s, wallet_id).is_empty());
        }
        arm_contact(&mut open(&path), id, rec.clone(), [0xC2; 32]);
        set_pending(&path, "anchor = x'01'");
        {
            let s = open(&path);
            assert!(s.pending_redrives(id).unwrap().is_empty());
            assert_corrupted(s.private_contact_redrives_for_wallet(wallet_id));
        }
        set_pending(
            &path,
            "anchor = x'5252525252525252525252525252525252525252525252525252525252525252', \
             private_contact_payment = NULL",
        );
        let s = open(&path);
        assert_eq!(s.pending_redrives(id).unwrap(), vec![rec]);
        assert!(contacts_for(&s, wallet_id).is_empty());
    }

    #[test]
    fn should_skip_damaged_note_spend_and_private_doc_rows_while_retaining_them() {
        let (note_id, guard_id) = (
            SubwalletId::new([0x31; 32], 2),
            SubwalletId::new([0x41; 32], 3),
        );
        let guard = redrive([0x61; 32], [0x71; 32], vec![], vec![0x81; 32]);
        let st = note_transfer_bytes([0x51; 32]);

        for &sql in BASE_CORRUPTIONS.iter().chain(&["attempts = -1"]) {
            let (_dir, path) = temp_store();
            {
                let mut s = open(&path);
                let rec = redrive([0x21; 32], [0x51; 32], vec![[0x91; 32]], st.clone());
                s.arm_redrive(note_id, rec).unwrap();
                s.arm_redrive(guard_id, guard.clone()).unwrap();
            }
            let stmt = format!("UPDATE shielded_pending_spends SET {sql} WHERE wallet_id = ?1");
            Connection::open(&path)
                .unwrap()
                .execute(&stmt, [note_id.wallet_id.as_slice()])
                .unwrap();
            let s = open(&path);
            assert!(s.pending_redrives(note_id).unwrap().is_empty());
            assert!(s.stale_pending_spends(note_id).unwrap().is_empty());
            assert_eq!(s.pending_redrives(guard_id).unwrap(), vec![guard.clone()]);
            assert_eq!(row_count(&path, "shielded_pending_spends"), 2);
        }

        let (_dir, path) = temp_store();
        let (wallet_id, id) = ([0x7A; 32], SubwalletId::new([0x7A; 32], 0));
        open(&path)
            .arm_redrive(id, doc_redrive(0x41, 0xE5, vec![[0x43; 32]]))
            .unwrap();
        set_pending(&path, "anchor = x'01'");
        let s = open(&path);
        assert!(s.pending_redrives(id).unwrap().is_empty());
        assert_corrupted(s.private_contact_redrives_for_wallet(wallet_id));
        assert!(s.private_contact_redrives_for_wallet([0x7B; 32]).is_ok());
    }

    #[test]
    fn should_preserve_memory_and_durable_guard_when_sql_write_fails() {
        let (_dir, path) = temp_store();
        let id = SubwalletId::new([0x91; 32], 2);
        let rec = redrive([0x12; 32], [0x23; 32], vec![], vec![0x34; 24]);
        {
            let mut s = open(&path);
            s.arm_redrive(id, rec.clone()).unwrap();
            s.engine.backend.pending_conn().execute_batch(
                "CREATE TRIGGER r_ins BEFORE INSERT ON shielded_pending_spends BEGIN SELECT RAISE(FAIL, 'ins'); END;
                 CREATE TRIGGER r_del BEFORE DELETE ON shielded_pending_spends BEGIN SELECT RAISE(FAIL, 'del'); END;",
            ).unwrap();
            let mut parked = rec.clone();
            parked.identity_nonce_finalized = true;
            assert!(
                s.arm_redrive(id, parked).is_err()
                    && s.pending_redrives(id).unwrap() == vec![rec.clone()]
            );
            assert!(
                s.clear_redrive(id, &rec.activity_id).is_err()
                    && s.pending_redrives(id).unwrap() == vec![rec.clone()]
            );
        }
        assert_eq!(open(&path).pending_redrives(id).unwrap(), vec![rec]);
    }

    #[test]
    fn should_scope_purges_retain_identity_guards_and_keep_spent_notes_monotonic() {
        let (_dir, path) = temp_store();
        let (id_a, id_b) = (
            SubwalletId::new([0xA1; 32], 0),
            SubwalletId::new([0xB2; 32], 0),
        );
        let mut guard = redrive([0x15; 32], [0x26; 32], vec![], vec![0x37; 24]);
        guard.attempts = 5;
        let nf = [0x3A; 32];
        {
            let mut s = open(&path);
            save_nf(&mut s, id_a, nf, 500);
            assert!(s.mark_spent(id_a, &nf).unwrap());
            save_nf(&mut s, id_a, nf, 500);
            assert!(s.is_note_spent(id_a, &nf).unwrap());
            assert!(s.get_unspent_notes(id_a).unwrap().is_empty());
            s.arm_redrive(id_a, mk_rec(0x7, 0x3A)).unwrap();
            assert!(!s.mark_spent(id_a, &nf).unwrap());
            assert!(s.pending_redrives(id_a).unwrap().is_empty());

            s.arm_redrive(id_a, guard.clone()).unwrap();
            s.arm_redrive(id_a, mk_rec(1, 0x0A)).unwrap();
            s.arm_redrive(id_b, mk_rec(2, 0x0B)).unwrap();
            s.reset_commitment_tree().unwrap();
            assert_eq!(s.pending_redrives(id_a).unwrap().len(), 2);
            assert_eq!(s.pending_redrives(id_b).unwrap().len(), 1);
            s.purge_subwallet(id_a).unwrap();
            assert_eq!(s.pending_redrives(id_a).unwrap(), vec![guard.clone()]);
        }
        {
            let mut s = open(&path);
            let wallet_guards = s.pending_redrives_for_wallet(id_a.wallet_id).unwrap();
            assert_eq!(wallet_guards, vec![(id_a, guard)]);
            s.purge_wallet(id_a.wallet_id).unwrap();
            assert!(s.pending_redrives(id_a).unwrap().is_empty());
            assert_eq!(s.pending_redrives(id_b).unwrap().len(), 1);
        }
        {
            let mut s = open(&path);
            assert!(s.pending_redrives(id_a).unwrap().is_empty());
            assert_eq!(s.pending_redrives(id_b).unwrap().len(), 1);
            s.purge_all_subwallets().unwrap();
            assert!(s.pending_redrives(id_b).unwrap().is_empty());
        }
        assert!(open(&path).pending_redrives(id_b).unwrap().is_empty());
    }

    #[test]
    fn should_witness_all_marked_leaves_track_size_reset_durably_and_check_mid_block_anchor() {
        let (dir, path) = temp_store();
        const N: u8 = 6;
        {
            let mut s = open_file_store(dir.path());
            assert_eq!(s.tree_size().unwrap(), 0);
            for i in 0..N {
                append_leaves(&mut s, i + 1, 1);
                assert_eq!(s.tree_size().unwrap(), u64::from(i + 1));
            }
            s.checkpoint_tree(u32::from(N)).unwrap();
        }
        let mut s = open(&path);
        assert_eq!(s.tree_size().unwrap(), u64::from(N));
        for pos in 0..u64::from(N) {
            assert!(s.witness(pos).unwrap().is_some(), "position {pos}");
        }

        // Reset flushes DELETEs into the main db file while the store stays open.
        s.reset_commitment_tree().unwrap();
        assert_eq!(s.tree_size().unwrap(), 0);
        let main_only = Connection::open_with_flags(
            format!("file:{}?immutable=1", path.display()),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
        )
        .unwrap();
        let shard_rows: i64 = main_only
            .query_row("SELECT COUNT(*) FROM commitment_tree_shards", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(shard_rows, 0);
        drop(main_only);

        // Post-reset append survives reload and mid-block depth-0 root differs from block boundaries.
        append_leaves(&mut s, 1, 3);
        s.checkpoint_tree(3).unwrap();
        let block1 = s.tree_anchor().unwrap();
        append_leaves(&mut s, 4, 1);
        s.checkpoint_tree(4).unwrap();
        let mid_block = s.tree_anchor().unwrap();
        let mut cmx1 = [0u8; 32];
        cmx1[0] = 1;
        let cmx0 = ExtractedNoteCommitment::from_bytes(&cmx1)
            .into_option()
            .unwrap();
        assert_eq!(
            s.witness(0).unwrap().unwrap().root(cmx0).to_bytes(),
            mid_block
        );
        append_leaves(&mut s, 5, 2);
        s.checkpoint_tree(6).unwrap();
        let block2 = s.tree_anchor().unwrap();
        assert!(mid_block != block1 && mid_block != block2 && block1 != block2);
        drop(s);
        assert_eq!(open(&path).tree_size().unwrap(), 6);
    }

    #[test]
    fn should_configure_recovery_connection_with_full_sync_and_tree_with_normal() {
        let (_dir, path) = temp_store();
        let pragma = |c: &Connection, k: &str| {
            c.pragma_query_value(None, k, |r| r.get::<_, i64>(0))
                .unwrap()
        };
        let s = open(&path);
        {
            let rec = s.engine.backend.pending_conn();
            assert_eq!(
                (pragma(&rec, "synchronous"), pragma(&rec, "fullfsync")),
                (2, 1)
            );
        }
        let tree = SqliteBackend::open_sqlite_conn(&path, false).unwrap();
        assert_eq!(pragma(&tree, "synchronous"), 1);
    }

    #[test]
    fn should_keep_a_journal_record_until_discharged_and_bound_heightless_anchors() {
        let (_dir, path) = temp_store();
        let (wallet_id, id) = ([0x5A; 32], SubwalletId::new([0x5A; 32], 1));
        let rec = doc_redrive(0x21, 0xC3, vec![[0x23; 32], [0x24; 32]]);
        let expected = PrivatePaymentRecord {
            account_index: 1,
            activity_id: rec.activity_id,
            anchor: rec.anchor,
            anchor_height: Some(0),
            commitment: [0xC3; 32],
            payment: sample_payment(),
            nullifiers: rec.nullifiers.clone(),
            entry_hash: Some([0; 32]),
            store_position: None,
        };
        {
            let mut s = open(&path);
            assert_eq!(s.legacy_anchor_tree_bound(), None);
            assert!(!s.private_payment_journal_open(wallet_id).unwrap());
            for nf in &rec.nullifiers {
                s.mark_pending(id, nf).unwrap();
            }
            arm_contact(&mut s, id, rec.clone(), [0xC3; 32]);
            assert!(s.private_payment_journal_open(wallet_id).unwrap());
            assert_eq!(
                s.private_payment_journal(wallet_id).unwrap(),
                vec![expected.clone()]
            );
            assert!(s.clear_pending(id, &[0x23; 32]).unwrap());
            assert!(s.pending_redrives(id).unwrap().is_empty());
            s.purge_subwallet(id).unwrap();
            s.purge_wallet(wallet_id).unwrap();
            s.purge_all_subwallets().unwrap();
            append_leaves(&mut s, 1, 3);
            assert_eq!(s.legacy_anchor_tree_bound(), None);
            s.reset_commitment_tree().unwrap();
            append_leaves(&mut s, 1, 1);
        }
        {
            let mut s = open(&path);
            assert_eq!(s.tree_size().unwrap(), 1);
            assert_eq!(s.legacy_anchor_tree_bound(), Some(3));
            assert!(s.private_payment_journal_open(wallet_id).unwrap());
            assert_eq!(
                s.private_payment_journal(wallet_id).unwrap(),
                vec![expected]
            );
            assert!(s.private_payment_journal([0x5B; 32]).unwrap().is_empty());
            assert!(s.discharge_private_payment(wallet_id, &[0xC3; 32]).unwrap());
            append_leaves(&mut s, 2, 4);
        }
        let s = open(&path);
        assert_eq!(s.legacy_anchor_tree_bound(), Some(5));
        assert!(s.private_payment_journal(wallet_id).unwrap().is_empty());
    }

    #[test]
    fn should_retire_undelivered_spend_atomically_and_fail_closed_on_corrupt_journal() {
        let cm = [0xC4; 32];
        for case in ["retired", "write fails", "re-broadcast claimed"] {
            let (_dir, path) = temp_store();
            let (wallet_id, id) = ([0x5C; 32], SubwalletId::new([0x5C; 32], 0));
            let rec = doc_redrive(0x31, 0xC4, vec![[0x33; 32]]);
            let mut s = open(&path);
            s.mark_pending(id, &[0x33; 32]).unwrap();
            arm_contact(&mut s, id, rec.clone(), cm);
            match case {
                "write fails" => s.engine.backend.pending_conn().execute_batch(
                    "CREATE TRIGGER r_jdel BEFORE DELETE ON shielded_private_payment_journal BEGIN SELECT RAISE(FAIL, 'fail'); END;",
                ).unwrap(),
                "re-broadcast claimed" => assert_eq!(s.bump_redrive_attempts(id, &rec.activity_id).unwrap(), 1),
                _ => {}
            }
            let retired = s.retire_undelivered_spend(id, &rec.activity_id, &[cm]);
            match case {
                "retired" => assert!(retired.unwrap()),
                "write fails" => assert!(retired.is_err()),
                _ => assert!(!retired.unwrap()),
            }
            let expected = if case == "retired" { (0, 0) } else { (1, 1) };
            let counts = |st: &FileBackedShieldedStore| {
                (
                    st.pending_redrives(id).unwrap().len(),
                    st.private_payment_journal(wallet_id).unwrap().len(),
                )
            };
            assert_eq!(counts(&s), expected);
            drop(s);
            assert_eq!(counts(&open(&path)), expected);
        }

        for (col, val, other_ok) in [
            ("record", "x'01'", true),
            ("commitment", "x'02'", true),
            ("wallet_id", "x'03'", false),
        ] {
            let (_dir, path) = temp_store();
            let (wallet_id, id) = ([0x6A; 32], SubwalletId::new([0x6A; 32], 0));
            {
                let mut s = open(&path);
                arm_contact(
                    &mut s,
                    id,
                    doc_redrive(0x31, 0xD4, vec![[0x33; 32]]),
                    [0xD4; 32],
                );
                let sql = format!("UPDATE shielded_private_payment_journal SET {col} = {val}");
                s.engine.backend.pending_conn().execute(&sql, []).unwrap();
            }
            let s = open(&path);
            assert_corrupted(s.private_payment_journal(wallet_id));
            assert_eq!(s.private_payment_journal([0x6B; 32]).is_ok(), other_ok);
            assert_eq!(row_count(&path, "shielded_private_payment_journal"), 1);
        }
    }

    #[test]
    fn should_raise_the_balance_change_signal_on_every_balance_mutation() {
        let (_dir, path) = temp_store();
        let mut s = open(&path);
        let mut ch = s.balance_change_signal().subscribe();
        ch.borrow_and_update();
        let id = SubwalletId::new([0x31; 32], 0);
        macro_rules! check {
            ($op:expr) => {{
                let _ = $op;
                assert!(
                    ch.has_changed().unwrap(),
                    "{} must raise signal",
                    stringify!($op)
                );
                ch.borrow_and_update();
            }};
        }

        check!(save_nf(&mut s, id, [1; 32], 100));
        check!(s.mark_pending(id, &[1; 32]).unwrap());
        check!(s.clear_pending(id, &[1; 32]).unwrap());
        check!(s.mark_pending_by(id, &[1; 32], 9).unwrap());
        check!(s
            .set_pending_spend(id, &[1; 32], [2; 32], [3; 32], None)
            .unwrap());
        check!(s.note_anchor_recorded(id, &[2; 32], 5).unwrap());
        check!(s.clear_pending_reserved_by(id, &[1; 32], 9).unwrap());
        check!(s.arm_redrive(id, mk_rec(4, 1)).unwrap());
        check!(s.bump_redrive_attempts(id, &[4; 32]).unwrap());
        check!(s.clear_redrive(id, &[4; 32]).unwrap());
        check!(s.arm_redrive(id, mk_rec(5, 1)).unwrap());
        check!(assert!(s
            .retire_undelivered_spend(id, &[5; 32], &[])
            .unwrap()));
        check!(s.mark_spent(id, &[1; 32]).unwrap());
        check!(s.set_last_synced_note_index(id, 7).unwrap());
        check!(s.restore_balance_metadata(id, 9, true, false));
        check!(s.forget_scan_evidence());
        check!(s.purge_subwallet(id).unwrap());
        check!(save_nf(&mut s, id, [2; 32], 50));
        check!(s.purge_wallet(id.wallet_id).unwrap());
        check!(save_nf(&mut s, id, [3; 32], 50));
        check!(s.purge_all_subwallets().unwrap());

        let _ = (
            s.local_account_balance(id).unwrap(),
            s.get_unspent_notes(id).unwrap(),
        );
        assert!(!ch.has_changed().unwrap());
    }

    #[test]
    fn should_enforce_single_owner_lock_and_release_on_drop_or_failed_open() {
        let (_dir, path) = temp_store();
        let id = SubwalletId::new([0xDF; 32], 0);
        let n = note(0, 1_000, 0xF3);
        let mut rec = redrive([0x74; 32], [0x75; 32], vec![n.nullifier], vec![0xAB; 96]);
        rec.anchor_height = Some(1);

        let mut first = open(&path);
        #[cfg(unix)]
        {
            let mut lp = path.as_os_str().to_owned();
            lp.push(".lock");
            assert_eq!(
                fs::metadata(&lp).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        assert_already_open(try_open(&path), &path);

        first.save_note(id, &n).unwrap();
        assert!(first.mark_pending(id, &n.nullifier).unwrap());
        first.arm_redrive(id, rec).unwrap();
        assert!(first.get_unspent_notes(id).unwrap().is_empty());
        assert_already_open(try_open(&path), &path);
        assert!(matches!(
            PlatformWalletError::from(FileShieldedStoreError::AlreadyOpen { path: path.clone() }),
            PlatformWalletError::ShieldedStoreError(m) if m.contains(&path.display().to_string())
        ));
        drop(first);

        let mut second = open(&path);
        second.save_note(id, &n).unwrap();
        assert!(second.get_unspent_notes(id).unwrap().is_empty());
        drop(second);

        let (_dir2, bad) = temp_store();
        fs::create_dir(&bad).unwrap();
        assert!(!matches!(
            try_open(&bad),
            Ok(_) | Err(FileShieldedStoreError::AlreadyOpen { .. })
        ));
        fs::remove_dir(&bad).unwrap();
        open(&bad);
    }

    #[cfg(unix)]
    #[test]
    fn should_refuse_symlink_db_and_canonicalize_directory_spellings() {
        let dir = tempfile::tempdir().unwrap();
        let (real, alias) = (
            dir.path().join("real.sqlite"),
            dir.path().join("alias.sqlite"),
        );
        symlink(&real, &alias).unwrap();

        assert_symlink_refused(try_open(&alias), &alias);
        assert!(!real.exists() && !dir.path().join("alias.sqlite.lock").exists());

        let live = open(&real);
        assert_symlink_refused(try_open(&alias), &alias);
        assert!(matches!(
            PlatformWalletError::from(FileShieldedStoreError::DatabasePathIsSymlink { path: alias.clone() }),
            PlatformWalletError::ShieldedStoreError(m) if m.contains(&alias.display().to_string())
        ));
        drop(live);
        assert_symlink_refused(try_open(&alias), &alias);
        drop(open(&real));

        let (r, o, l) = (
            dir.path().join("r"),
            dir.path().join("o"),
            dir.path().join("l"),
        );
        fs::create_dir(&r).unwrap();
        fs::create_dir(&o).unwrap();
        symlink(&r, &l).unwrap();
        let canonical = r.canonicalize().unwrap().join("db.sqlite");
        let through_link = l.join("db.sqlite");
        let relative = relative_to_cwd(&canonical);
        assert!(relative.is_relative());

        for (first, second) in [
            (&through_link, &canonical),
            (&canonical, &relative),
            (&relative, &through_link),
        ] {
            let live = open(first);
            assert_already_open(try_open(second), second);
            drop(live);
        }
        assert!(canonical.exists());

        let mut s = open(&through_link);
        s.append_commitment(&[0x31; 32], true).unwrap();
        fs::remove_file(&l).unwrap();
        symlink(&o, &l).unwrap();
        s.reset_commitment_tree().unwrap();
        assert_eq!(s.tree_size().unwrap(), 0);
        assert!(!o.join("db.sqlite").exists());
    }
}
