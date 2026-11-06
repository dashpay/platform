//! File-backed `ShieldedStore` impl.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error as StdError;
use std::fmt;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::ops::{Deref, DerefMut};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use dpp::serialization::{PlatformDeserializableTrusted, PlatformSerializable};
use dpp::state_transition::StateTransition;
use grovedb_commitment_tree::{ClientPersistentCommitmentTree, Position, Retention};
use rusqlite::{Connection, OptionalExtension};
use tokio::sync::watch;

use super::balance::{ShieldedBalanceSource, ShieldedLocalAccountBalance};
use super::store::{
    AdmissionToken, ClaimKeyReservation, ClaimKeyReservationOutcome, PendingRedrive,
    PrivateContactPayment, PrivatePaymentEntry, PrivatePaymentRecord, ShieldedNote,
    ShieldedOutgoingNote, ShieldedStore, SpendContext, StalePendingSpend, SubwalletId,
    SubwalletState,
};
use super::tip_recipients::{self, ConfirmedTipRecipient};
use crate::error::PlatformWalletError;
use crate::wallet::platform_wallet::WalletId;

const PRIVATE_DOCUMENT_CREATE_KIND: &str = "private document create from shielded pool";

type JournalRow = ([u8; 32], Vec<u8>);

/// Error type for [`FileBackedShieldedStore`].
#[derive(Debug)]
pub enum FileShieldedStoreError {
    /// SQLite or commitment-tree operation failed.
    Storage(String),
    /// A durable recovery row cannot be interpreted safely. It is retained.
    RecoveryCorrupted {
        account_index: Option<u32>,
        reason: String,
    },
    /// Another live store, in this process or another, already owns the file
    /// at `path`. Nothing was opened; drop that store before opening again.
    AlreadyOpen { path: PathBuf },
    /// `path` names a symlink rather than the database file itself. Nothing
    /// was opened; open the file it points to.
    DatabasePathIsSymlink { path: PathBuf },
}

impl fmt::Display for FileShieldedStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Storage(message) => f.write_str(message),
            Self::RecoveryCorrupted {
                account_index,
                reason,
            } => write!(
                f,
                "damaged shielded recovery record (account {account_index:?}): {reason}"
            ),
            Self::AlreadyOpen { path } => write!(
                f,
                "shielded store {} is already open in another live store",
                path.display()
            ),
            Self::DatabasePathIsSymlink { path } => write!(
                f,
                "shielded store path {} is a symlink, not the database file",
                path.display()
            ),
        }
    }
}

impl StdError for FileShieldedStoreError {}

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

pub(crate) type BalanceChangeSignal = Arc<watch::Sender<u64>>;

/// Raise `signal` (see [`BalanceChangeSignal`]). Never fails and never waits
/// on anything but the channel's own short lock, so it is safe to call from a
/// synchronous method while the caller holds the store write lock.
pub(crate) fn raise_balance_change(signal: &watch::Sender<u64>) {
    signal.send_modify(|counter| *counter = counter.wrapping_add(1));
}

/// The store's per-subwallet state. Everything the local balance reads
/// (`FileBackedShieldedStore::local_account_balance`: notes, spent marks, pending reservations, the
/// scan watermark and the balance provenance) lives here, so every mutable access raises the
/// balance change signal before handing out the map: a mutating method cannot change the balance
/// without raising it. The raise lands while the caller still holds the store exclusively, so a
/// watcher reads the store only once the mutation is done.
struct SignalledSubwallets {
    map: BTreeMap<SubwalletId, SubwalletState>,
    signal: BalanceChangeSignal,
}

impl SignalledSubwallets {
    fn new() -> Self {
        Self {
            map: BTreeMap::new(),
            signal: Arc::new(watch::Sender::new(0)),
        }
    }
}

impl Deref for SignalledSubwallets {
    type Target = BTreeMap<SubwalletId, SubwalletState>;

    fn deref(&self) -> &Self::Target {
        &self.map
    }
}

impl DerefMut for SignalledSubwallets {
    fn deref_mut(&mut self) -> &mut Self::Target {
        raise_balance_change(&self.signal);
        &mut self.map
    }
}

/// File-backed shielded store: SQLite-persisted commitment tree plus in-memory per-subwallet
/// decrypted notes / nullifier bookkeeping.
pub struct FileBackedShieldedStore {
    tree: Mutex<ClientPersistentCommitmentTree>,
    path: PathBuf,
    max_checkpoints: usize,
    subwallets: SignalledSubwallets,
    /// Second connection on the same SQLite file, owning the recovery tables:
    /// `shielded_pending_spends` (armed [`PendingRedrive`] records) and the private payment
    /// journal. Separate from `tree` because the commitment-tree wrapper takes its `Connection` by
    /// value; WAL mode makes the two-connection setup safe. It commits at `synchronous=FULL`
    /// ([`Self::open_recovery_connection`]): a recovery record saved before a broadcast must
    /// survive a power loss, unlike the rebuildable tree. `Mutex` for the same `Sync`-shim reason
    /// as `tree`.
    pending_conn: Mutex<rusqlite::Connection>,
    private_contact_payments: BTreeMap<(SubwalletId, [u8; 32]), SavedPrivateContactPayment>,
    unloaded_private_contact_payments: BTreeSet<Option<WalletId>>,
    unloaded_note_spends: BTreeSet<Option<WalletId>>,
    private_payment_journal: BTreeMap<(WalletId, [u8; 32]), PrivatePaymentRecord>,
    private_payment_journals: BTreeSet<WalletId>,
    unreadable_private_payment_journal: BTreeSet<Option<WalletId>>,
    legacy_anchor_tree_bound: Option<u64>,
    /// Test-only injection point for a failing [`ShieldedStore::purge_wallet`]
    /// — see [`fail_purge_wallet_for_tests`](Self::fail_purge_wallet_for_tests).
    #[cfg(test)]
    fail_purge_wallet: std::sync::atomic::AtomicBool,
    _owner_lock: Option<File>,
}

/// The private contact request association a saved record carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SavedPrivateContactPayment {
    /// The association, as it was saved.
    Readable(PrivateContactPayment),
    /// A non-null association that does not decode, or a column that does
    /// not read: restoring the record's wallet fails, so its holds stay.
    Unreadable,
}

impl super::token_pool::TokenPoolConnection for FileBackedShieldedStore {
    fn with_token_pool_conn<T>(
        &self,
        f: impl FnOnce(&mut rusqlite::Connection) -> Result<T, PlatformWalletError>,
    ) -> Result<T, PlatformWalletError> {
        let mut conn = self.pending_conn.lock().map_err(|e| {
            PlatformWalletError::ShieldedStoreError(format!("pending_conn mutex: {e}"))
        })?;
        f(&mut conn)
    }
}

impl FileBackedShieldedStore {
    fn evict_private_contact_payments(&mut self, id: SubwalletId) {
        let live = self.subwallets.get(&id);
        self.private_contact_payments
            .retain(|(owner, activity_id), _| {
                *owner != id || live.is_some_and(|sw| sw.redrives.contains_key(activity_id))
            });
    }

    fn arm_redrive_paying_for(
        &mut self,
        id: SubwalletId,
        redrive: PendingRedrive,
        payment: Option<PrivateContactPayment>,
        records: &[PrivatePaymentRecord],
    ) -> Result<(), FileShieldedStoreError> {
        let journal_rows = Self::journal_rows(records)?;
        {
            let mut conn = self
                .pending_conn
                .lock()
                .map_err(|e| FileShieldedStoreError::Storage(format!("pending_conn mutex: {e}")))?;
            let tx = conn
                .transaction()
                .map_err(|e| FileShieldedStoreError::Storage(format!("begin redrive: {e}")))?;
            let nullifier_blob: Vec<u8> = redrive.nullifiers.iter().flatten().copied().collect();
            let spend_context = match redrive.spend_context {
                Some(context) => Some(
                    context
                        .to_bytes()
                        .ok_or_else(|| {
                            FileShieldedStoreError::Storage(
                                "the spend's protocol context has no stored form".to_string(),
                            )
                        })?
                        .to_vec(),
                ),
                None => None,
            };
            tx.execute(
                "INSERT OR REPLACE INTO shielded_pending_spends \
                 (wallet_id, account_index, activity_id, anchor, nullifiers, st_bytes, attempts, identity_nonce_finalized, identity_user_abandoned, private_contact_payment, anchor_height, spend_context, identity_index) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                rusqlite::params![
                    id.wallet_id.as_slice(),
                    id.account_index,
                    redrive.activity_id.as_slice(),
                    redrive.anchor.as_slice(),
                    nullifier_blob,
                    redrive.st_bytes,
                    redrive.attempts,
                    redrive.identity_nonce_finalized,
                    redrive.identity_user_abandoned,
                    payment.map(|payment| payment.to_bytes().to_vec()),
                    redrive
                        .anchor_height
                        .and_then(|height| i64::try_from(height).ok()),
                    spend_context,
                    redrive.identity_index,
                ],
            )
            .map_err(|e| FileShieldedStoreError::Storage(format!("persist redrive: {e}")))?;
            tx.execute(
                "UPDATE shielded_token_pool_notes SET record_saved = 1 \
                 WHERE wallet_id = ?1 AND account_index = ?2 AND reserved_by = ?3",
                rusqlite::params![
                    id.wallet_id.as_slice(),
                    id.account_index,
                    redrive.activity_id.as_slice()
                ],
            )
            .map_err(|e| FileShieldedStoreError::Storage(format!("mark token hold saved: {e}")))?;
            Self::insert_journal_rows(&tx, id.wallet_id, &journal_rows)?;
            tx.commit()
                .map_err(|e| FileShieldedStoreError::Storage(format!("commit redrive: {e}")))?;
        }
        if !records.is_empty() {
            self.private_payment_journals.insert(id.wallet_id);
        }
        for record in records {
            self.private_payment_journal
                .insert((id.wallet_id, record.commitment), record.clone());
        }
        match payment {
            Some(payment) => {
                self.private_contact_payments.insert(
                    (id, redrive.activity_id),
                    SavedPrivateContactPayment::Readable(payment),
                );
            }
            None => {
                self.private_contact_payments
                    .remove(&(id, redrive.activity_id));
            }
        }
        self.subwallets.entry(id).or_default().arm_redrive(redrive);
        Ok(())
    }

    fn journal_rows(
        records: &[PrivatePaymentRecord],
    ) -> Result<Vec<JournalRow>, FileShieldedStoreError> {
        records
            .iter()
            .map(|record| {
                record
                    .to_bytes()
                    .map(|bytes| (record.commitment, bytes))
                    .ok_or_else(|| {
                        FileShieldedStoreError::Storage(
                            "a private payment's journal record spends no note, or too many"
                                .to_string(),
                        )
                    })
            })
            .collect()
    }

    fn insert_journal_rows(
        tx: &rusqlite::Transaction<'_>,
        wallet_id: WalletId,
        rows: &[JournalRow],
    ) -> Result<(), FileShieldedStoreError> {
        if rows.is_empty() {
            return Ok(());
        }
        tx.execute(
            "INSERT OR IGNORE INTO shielded_private_payment_journal_wallets (wallet_id) \
             VALUES (?1)",
            rusqlite::params![wallet_id.as_slice()],
        )
        .map_err(|e| FileShieldedStoreError::Storage(format!("open payment journal: {e}")))?;
        for (commitment, bytes) in rows {
            tx.execute(
                "INSERT OR REPLACE INTO shielded_private_payment_journal \
                 (wallet_id, commitment, record) VALUES (?1, ?2, ?3)",
                rusqlite::params![wallet_id.as_slice(), commitment.as_slice(), bytes],
            )
            .map_err(|e| FileShieldedStoreError::Storage(format!("journal payment: {e}")))?;
        }
        Ok(())
    }

    fn load_private_payment_journal(&mut self) -> Result<(), FileShieldedStoreError> {
        let conn = self
            .pending_conn
            .lock()
            .map_err(|e| FileShieldedStoreError::Storage(format!("pending_conn mutex: {e}")))?;
        let mut journals = conn
            .prepare("SELECT wallet_id FROM shielded_private_payment_journal_wallets")
            .map_err(|e| FileShieldedStoreError::Storage(format!("prepare journals: {e}")))?;
        let wallets = journals
            .query_map([], |row| row.get::<_, Vec<u8>>(0))
            .map_err(|e| FileShieldedStoreError::Storage(format!("query journals: {e}")))?;
        for wallet in wallets {
            if let Some(wallet_id) = wallet
                .ok()
                .and_then(|bytes| <[u8; 32]>::try_from(bytes.as_slice()).ok())
            {
                self.private_payment_journals.insert(wallet_id);
            }
        }
        drop(journals);
        let mut statement = conn
            .prepare("SELECT wallet_id, commitment, record FROM shielded_private_payment_journal")
            .map_err(|e| FileShieldedStoreError::Storage(format!("prepare journal: {e}")))?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, Vec<u8>>(0).ok(),
                    row.get::<_, Vec<u8>>(1).ok(),
                    row.get::<_, Vec<u8>>(2).ok(),
                ))
            })
            .map_err(|e| FileShieldedStoreError::Storage(format!("query journal: {e}")))?;
        for row in rows {
            let (wallet_id, commitment, record) =
                row.map_err(|e| FileShieldedStoreError::Storage(format!("read journal: {e}")))?;
            let wallet_id = wallet_id.and_then(|bytes| <[u8; 32]>::try_from(bytes.as_slice()).ok());
            let read = wallet_id.and_then(|wallet_id| {
                let commitment = <[u8; 32]>::try_from(commitment?.as_slice()).ok()?;
                let record = PrivatePaymentRecord::from_bytes(&record?)?;
                (record.commitment == commitment).then_some((wallet_id, record))
            });
            match read {
                Some((wallet_id, record)) => {
                    self.private_payment_journal
                        .insert((wallet_id, record.commitment), record);
                }
                None => {
                    tracing::warn!(
                        "retaining a private payment journal record that does not read back; \
                         its wallet's private contact request holds stay"
                    );
                    self.unreadable_private_payment_journal.insert(wallet_id);
                }
            }
        }
        Ok(())
    }

    pub(crate) fn confirmed_tip_recipient(
        &self,
        wallet_id: WalletId,
        label: &str,
    ) -> Result<Option<ConfirmedTipRecipient>, FileShieldedStoreError> {
        let conn = self
            .pending_conn
            .lock()
            .map_err(|e| FileShieldedStoreError::Storage(format!("pending_conn mutex: {e}")))?;
        let Some((identity_id, address)) = tip_recipients::confirmed(&conn, wallet_id, label)
            .map_err(|e| FileShieldedStoreError::Storage(format!("read tip recipient: {e}")))?
        else {
            return Ok(None);
        };
        match (
            <[u8; 32]>::try_from(identity_id.as_slice()),
            <[u8; 43]>::try_from(address.as_slice()),
        ) {
            (Ok(identity_id), Ok(address)) => Ok(Some((identity_id, address))),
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
        let conn = self
            .pending_conn
            .lock()
            .map_err(|e| FileShieldedStoreError::Storage(format!("pending_conn mutex: {e}")))?;
        tip_recipients::confirm(&conn, wallet_id, label, recipient)
            .map_err(|e| FileShieldedStoreError::Storage(format!("save tip recipient: {e}")))
    }

    /// Whether a damaged note-spend recovery row of `wallet_id`, or of a wallet that does not read,
    /// was retained without being loaded: a spend it records may still land, but nothing here holds
    /// its activity id, so what it holds must not be judged orphaned.
    pub(crate) fn has_unloaded_note_spends(&self, wallet_id: WalletId) -> bool {
        self.unloaded_note_spends.contains(&Some(wallet_id))
            || self.unloaded_note_spends.contains(&None)
    }

    /// The signal this store raises on every change to what [`Self::local_account_balance`] returns
    /// (see [`SignalledSubwallets`]). The coordinator takes it before it wraps the store in its
    /// lock, so watching it never needs the store lock.
    pub(crate) fn balance_change_signal(&self) -> BalanceChangeSignal {
        Arc::clone(&self.subwallets.signal)
    }

    pub(super) fn local_account_balance(
        &self,
        id: SubwalletId,
    ) -> Result<ShieldedLocalAccountBalance, FileShieldedStoreError> {
        let state = self.subwallets.get(&id);
        Ok(ShieldedLocalAccountBalance {
            spendable_credits: self.spendable_balance(id)?,
            last_scanned_index: state.and_then(|state| state.last_scanned_index),
            source: state.map(|state| state.balance_source).unwrap_or_default(),
        })
    }

    pub(super) fn restore_balance_metadata(
        &mut self,
        id: SubwalletId,
        index: u64,
        has_sync_state: bool,
        has_notes: bool,
    ) {
        let state = self.subwallets.entry(id).or_default();
        state.last_synced_index = state.last_synced_index.max(index);
        if has_sync_state || index > 0 {
            state.last_scanned_index = Some(state.last_scanned_index.unwrap_or(0).max(index));
        }
        if state.balance_source == ShieldedBalanceSource::NoHistory
            && (has_notes || has_sync_state || index > 0)
        {
            state.balance_source = ShieldedBalanceSource::Restored;
        }
    }

    pub(super) fn forget_scan_evidence(&mut self) {
        for state in self.subwallets.values_mut() {
            state.last_scanned_index = None;
            state.balance_source = ShieldedBalanceSource::NoHistory;
        }
    }

    /// Open or create a shielded store at `path`.
    ///
    /// The file is identified by its canonical parent directory and file name, so relative paths
    /// and symlinked directories reach the same lock. A path whose last component is a symlink is
    /// refused with [`FileShieldedStoreError::DatabasePathIsSymlink`]. Hard links to the database
    /// file are unsupported, and so are network filesystems, where the lock may not exclude a
    /// second open in the same process. On a volume where the parent directory cannot be
    /// canonicalized the open fails rather than fall back to a spelling another open might not
    /// share.
    ///
    /// The `.lock` file is not a pidfile: never delete it while a store may be open, or the next
    /// open takes a fresh lock beside the live one. A child process spawned while the store is open
    /// briefly shares the lock's descriptor until it execs.
    pub fn open_path(
        path: impl AsRef<Path>,
        max_checkpoints: usize,
    ) -> Result<Self, FileShieldedStoreError> {
        let requested = path.as_ref();
        let path = Self::canonical_store_path(requested)?;
        let owner_lock = Self::lock_owner(&path, requested)?;
        Self::open_canonical(path, Some(owner_lock), max_checkpoints)
    }

    #[cfg(test)]
    pub(crate) fn open_file_view(
        path: impl AsRef<Path>,
        max_checkpoints: usize,
    ) -> Result<Self, FileShieldedStoreError> {
        let path = Self::canonical_store_path(path.as_ref())?;
        Self::open_canonical(path, None, max_checkpoints)
    }

    fn open_canonical(
        path: PathBuf,
        owner_lock: Option<File>,
        max_checkpoints: usize,
    ) -> Result<Self, FileShieldedStoreError> {
        let conn = Self::open_tuned_connection(&path)?;
        let tree = ClientPersistentCommitmentTree::open(conn, max_checkpoints)
            .map_err(|e| FileShieldedStoreError::Storage(format!("open commitment tree: {e}")))?;
        // The recovery connection (`synchronous=FULL`, `fullfsync`): it owns
        // the unreconstructable claim-recovery row too (#4313 review finding
        // file_store.rs:107). `mut` for the identity_index migration below.
        let mut pending_conn = Self::open_recovery_connection(&path)?;
        pending_conn
            .execute(
                "CREATE TABLE IF NOT EXISTS shielded_pending_spends (
                    wallet_id     BLOB    NOT NULL,
                    account_index INTEGER NOT NULL,
                    activity_id   BLOB    NOT NULL,
                    anchor        BLOB    NOT NULL,
                    nullifiers    BLOB    NOT NULL,
                    st_bytes      BLOB    NOT NULL,
                    attempts      INTEGER NOT NULL DEFAULT 0,
                    identity_nonce_finalized INTEGER NOT NULL DEFAULT 0,
                    identity_user_abandoned INTEGER NOT NULL DEFAULT 0,
                    identity_index INTEGER,
                    PRIMARY KEY (wallet_id, account_index, activity_id)
                )",
                [],
            )
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("create pending_spends table: {e}"))
            })?;
        let columns = {
            let mut statement = pending_conn
                .prepare("PRAGMA table_info(shielded_pending_spends)")
                .map_err(|e| {
                    FileShieldedStoreError::Storage(format!("inspect pending schema: {e}"))
                })?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(1))
                .map_err(|e| {
                    FileShieldedStoreError::Storage(format!("read pending schema: {e}"))
                })?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|e| FileShieldedStoreError::Storage(format!("read pending column: {e}")))?
        };
        for column in ["identity_nonce_finalized", "identity_user_abandoned"] {
            if !columns.iter().any(|existing| existing == column) {
                pending_conn.execute(&format!("ALTER TABLE shielded_pending_spends ADD COLUMN {column} INTEGER NOT NULL DEFAULT 0"), [])
                    .map_err(|e| FileShieldedStoreError::Storage(format!("upgrade pending schema: {e}")))?;
            }
        }
        if !columns.iter().any(|existing| existing == "anchor_height") {
            pending_conn
                .execute(
                    "ALTER TABLE shielded_pending_spends ADD COLUMN anchor_height INTEGER",
                    [],
                )
                .map_err(|e| {
                    FileShieldedStoreError::Storage(format!("upgrade pending schema: {e}"))
                })?;
        }
        if !columns.iter().any(|existing| existing == "spend_context") {
            pending_conn
                .execute(
                    "ALTER TABLE shielded_pending_spends ADD COLUMN spend_context BLOB",
                    [],
                )
                .map_err(|e| {
                    FileShieldedStoreError::Storage(format!("upgrade pending schema: {e}"))
                })?;
        }
        if !columns
            .iter()
            .any(|existing| existing == "private_contact_payment")
        {
            pending_conn
                .execute(
                    "ALTER TABLE shielded_pending_spends ADD COLUMN private_contact_payment BLOB",
                    [],
                )
                .map_err(|e| {
                    FileShieldedStoreError::Storage(format!("upgrade pending schema: {e}"))
                })?;
        }
        pending_conn
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS shielded_private_payment_journal (
                    wallet_id  BLOB NOT NULL,
                    commitment BLOB NOT NULL,
                    record     BLOB NOT NULL,
                    PRIMARY KEY (wallet_id, commitment)
                );
                CREATE TABLE IF NOT EXISTS shielded_private_payment_journal_wallets (
                    wallet_id BLOB NOT NULL PRIMARY KEY
                );",
            )
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("create private payment journal: {e}"))
            })?;
        pending_conn
            .execute(
                "CREATE TABLE IF NOT EXISTS shielded_store_meta (
                    key   TEXT    NOT NULL PRIMARY KEY,
                    value INTEGER NOT NULL
                )",
                [],
            )
            .map_err(|e| FileShieldedStoreError::Storage(format!("create store meta: {e}")))?;
        super::token_pool::create_tables(&pending_conn).map_err(|e| {
            FileShieldedStoreError::Storage(format!("create token pool tables: {e}"))
        })?;
        tip_recipients::create_table(&pending_conn).map_err(|e| {
            FileShieldedStoreError::Storage(format!("create tip recipients table: {e}"))
        })?;
        Self::add_pending_spends_identity_index(&mut pending_conn)?;
        // Cross-instance / cross-PROCESS lifecycle admission (#4313). Lives in
        // the same SQLite file as the records it protects — that file is the
        // only thing two `FileBackedShieldedStore` instances (or two
        // processes) opened on the same path actually share, and SQLite's
        // one-writer-at-a-time rule is what makes the protocol's two entry
        // points totally ordered. See `store::LifecycleAdmission`.
        //
        // Deliberately NOT rehydrated into memory and deliberately not wiped
        // at open: rows are judged purely by `expires_at`, so a holder that
        // died leaves an entry that simply ages out, and a LIVE holder in
        // another process keeps its admission across our open.
        pending_conn
            .execute(
                "CREATE TABLE IF NOT EXISTS shielded_lifecycle_admission (
                    token       BLOB    NOT NULL PRIMARY KEY,
                    destructive INTEGER NOT NULL,
                    wallet_id   BLOB,
                    expires_at  INTEGER NOT NULL
                )",
                [],
            )
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("create lifecycle_admission table: {e}"))
            })?;
        // One-time claim-key reservations (#4313 review finding cr-9d0e1a44).
        // The lifecycle admission above is per-WALLET and orders a claim
        // against a purge; it admits BOTH claims of the same invitation. This
        // table is per-INVITATION: the PRIMARY KEY is what turns
        // `INSERT ... ON CONFLICT DO NOTHING` into real mutual exclusion
        // between two coordinators — or two processes — on one file, which is
        // exactly where the coordinator's per-FVK mutex has no reach.
        //
        // Same lifetime rules as the admission table: rows are judged purely by
        // `expires_at` and never wiped at open, so a live holder in another
        // process keeps its reservation across our open while a dead one ages
        // out.
        pending_conn
            .execute(
                "CREATE TABLE IF NOT EXISTS shielded_one_time_claim_reservation (
                    wallet_id        BLOB    NOT NULL,
                    claim_record_key BLOB    NOT NULL,
                    token            BLOB    NOT NULL,
                    expires_at       INTEGER NOT NULL,
                    PRIMARY KEY (wallet_id, claim_record_key)
                )",
                [],
            )
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!(
                    "create one_time_claim_reservation table: {e}"
                ))
            })?;
        // Wallet-removal tombstones (#4313 review finding 5ca995a0d2aa). On the
        // DURABLE connection, and for the same reason the claim record is: this
        // row's whole job is to survive the process death that would otherwise
        // lose the deferral, so a WAL frame that only reached the OS is not
        // good enough.
        //
        // Unlike the two lease tables above there is no `expires_at` and these
        // rows are never aged out at open. A tombstone is not a lease — it
        // records that a removed wallet's state may still be on disk, which
        // stays true until a purge makes it false. Only `clear_wallet_removal`,
        // after a purge that actually succeeded, may delete one.
        pending_conn
            .execute(
                "CREATE TABLE IF NOT EXISTS shielded_wallet_removal (
                    wallet_id   BLOB    NOT NULL PRIMARY KEY,
                    recorded_at INTEGER NOT NULL
                )",
                [],
            )
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("create wallet_removal table: {e}"))
            })?;
        let mut store = Self {
            tree: Mutex::new(tree),
            path,
            max_checkpoints,
            subwallets: SignalledSubwallets::new(),
            pending_conn: Mutex::new(pending_conn),
            private_contact_payments: BTreeMap::new(),
            unloaded_private_contact_payments: BTreeSet::new(),
            unloaded_note_spends: BTreeSet::new(),
            private_payment_journal: BTreeMap::new(),
            private_payment_journals: BTreeSet::new(),
            unreadable_private_payment_journal: BTreeSet::new(),
            legacy_anchor_tree_bound: None,
            #[cfg(test)]
            fail_purge_wallet: std::sync::atomic::AtomicBool::new(false),
            _owner_lock: owner_lock,
        };
        let size = store.tree_size()?;
        let largest = store.raise_largest_tree_size(size)?;
        store.legacy_anchor_tree_bound = (largest > 0).then_some(largest);
        store.rehydrate_pending_spends()?;
        store.load_private_payment_journal()?;
        Ok(store)
    }

    fn canonical_store_path(requested: &Path) -> Result<PathBuf, FileShieldedStoreError> {
        let name = requested.file_name().ok_or_else(|| {
            FileShieldedStoreError::Storage(format!(
                "shielded store path {} has no file name",
                requested.display()
            ))
        })?;
        let parent = requested
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let parent = parent.canonicalize().map_err(|e| {
            FileShieldedStoreError::Storage(format!(
                "resolve shielded store directory {}: {e}",
                parent.display()
            ))
        })?;
        let path = parent.join(name);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                Err(FileShieldedStoreError::DatabasePathIsSymlink {
                    path: requested.to_path_buf(),
                })
            }
            Ok(_) => Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(path),
            Err(e) => Err(FileShieldedStoreError::Storage(format!(
                "inspect shielded store {}: {e}",
                path.display()
            ))),
        }
    }

    /// Take the store's lifetime lock on the sidecar `<path>.lock`, where `path` is the canonical
    /// store path. A refusal names `requested`, the path the caller gave. The SQLite file itself is
    /// never locked here, so SQLite's own locking is untouched.
    fn lock_owner(path: &Path, requested: &Path) -> Result<File, FileShieldedStoreError> {
        let mut lock_path = path.as_os_str().to_owned();
        lock_path.push(".lock");
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        options.mode(0o600);
        let lock = options.open(&lock_path).map_err(|e| {
            FileShieldedStoreError::Storage(format!(
                "open store lock {}: {e}",
                Path::new(&lock_path).display()
            ))
        })?;
        match lock.try_lock() {
            Ok(()) => Ok(lock),
            Err(TryLockError::WouldBlock) => Err(FileShieldedStoreError::AlreadyOpen {
                path: requested.to_path_buf(),
            }),
            Err(TryLockError::Error(e)) => Err(FileShieldedStoreError::Storage(format!(
                "lock store {}: {e}",
                Path::new(&lock_path).display()
            ))),
        }
    }

    fn raise_largest_tree_size(&self, size: u64) -> Result<u64, FileShieldedStoreError> {
        let size = i64::try_from(size).map_err(|_| {
            FileShieldedStoreError::Storage(format!("tree size {size} past SQLite's integers"))
        })?;
        let conn = self
            .pending_conn
            .lock()
            .map_err(|e| FileShieldedStoreError::Storage(format!("pending_conn mutex: {e}")))?;
        conn.execute(
            "INSERT INTO shielded_store_meta (key, value) VALUES ('largest_tree_size', ?1) \
             ON CONFLICT(key) DO UPDATE SET value = MAX(value, excluded.value)",
            rusqlite::params![size],
        )
        .map_err(|e| FileShieldedStoreError::Storage(format!("raise largest tree size: {e}")))?;
        let largest: i64 = conn
            .query_row(
                "SELECT value FROM shielded_store_meta WHERE key = 'largest_tree_size'",
                [],
                |row| row.get(0),
            )
            .map_err(|e| FileShieldedStoreError::Storage(format!("read largest tree size: {e}")))?;
        u64::try_from(largest).map_err(|_| FileShieldedStoreError::RecoveryCorrupted {
            account_index: None,
            reason: format!("a negative largest tree size {largest}"),
        })
    }

    /// Add `shielded_pending_spends.identity_index` to a database created
    /// before that column existed (#4313 review finding 5d4d6efa).
    ///
    /// This store versions its schema by `CREATE TABLE IF NOT EXISTS` rather
    /// than by `user_version`, so the matching idempotent form for a new column
    /// is "read `PRAGMA table_info` and add it if absent". The column is
    /// NULLABLE with no default: an existing claim record genuinely does not
    /// know which slot its attempt targeted, and `NULL` says exactly that —
    /// far better than back-filling a guess a resume would then enforce.
    ///
    /// # Racing opens
    ///
    /// Probe-then-ALTER is only idempotent if the two are ONE step. Two
    /// processes (or two `FileBackedShieldedStore` instances) opening the same
    /// path concurrently would otherwise both read "absent" and both ALTER,
    /// and the loser's `open_path` would fail outright with
    /// `duplicate column name` (#4313 review finding file_store.rs:206). Two
    /// independent guards close that:
    ///
    /// 1. `BEGIN IMMEDIATE` takes the write lock BEFORE the probe, so SQLite's
    ///    one-writer rule totally orders the probe+ALTER pairs against each
    ///    other — the second one to run sees the column and does nothing.
    /// 2. A `duplicate column name` failure is tolerated as benign anyway.
    ///    The post-condition this function owes its caller is "the column
    ///    exists", and that error says it does. Belt and braces, because the
    ///    cost of being wrong is a store that will not open at all.
    fn add_pending_spends_identity_index(
        conn: &mut Connection,
    ) -> Result<(), FileShieldedStoreError> {
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("begin pending_spends migration: {e}"))
            })?;
        let present = {
            let mut stmt = tx
                .prepare("SELECT 1 FROM pragma_table_info('shielded_pending_spends') WHERE name = 'identity_index'")
                .map_err(|e| {
                    FileShieldedStoreError::Storage(format!("prepare pending_spends column probe: {e}"))
                })?;
            stmt.exists([]).map_err(|e| {
                FileShieldedStoreError::Storage(format!("probe pending_spends columns: {e}"))
            })?
        };
        if !present {
            match tx.execute(
                "ALTER TABLE shielded_pending_spends ADD COLUMN identity_index INTEGER",
                [],
            ) {
                Ok(_) => {}
                Err(e) if Self::is_duplicate_column(&e) => {
                    // Guard 2 above: another opener won the race and the
                    // column is already there, which is exactly the state
                    // this function exists to reach.
                    tracing::debug!(
                        "shielded_pending_spends.identity_index already added by a concurrent \
                         opener; treating as migrated"
                    );
                }
                Err(e) => {
                    return Err(FileShieldedStoreError::Storage(format!(
                        "add pending_spends.identity_index: {e}"
                    )))
                }
            }
        }
        tx.commit().map_err(|e| {
            FileShieldedStoreError::Storage(format!("commit pending_spends migration: {e}"))
        })?;
        Ok(())
    }

    /// Whether `e` is SQLite's `duplicate column name` rejection of an
    /// `ALTER TABLE ... ADD COLUMN` — i.e. "the column you asked for is
    /// already there".
    ///
    /// Matched on the message rather than on a code: SQLite reports it as a
    /// bare `SQLITE_ERROR` with no distinguishing extended code, so the text
    /// is the only discriminator available. Deliberately narrow — every other
    /// `SQLITE_ERROR` still fails the open.
    fn is_duplicate_column(e: &rusqlite::Error) -> bool {
        matches!(
            e,
            rusqlite::Error::SqliteFailure(_, Some(msg))
                if msg.to_ascii_lowercase().contains("duplicate column name")
        )
    }

    /// Lock the durable pending/lifecycle connection, mapping mutex
    /// poisoning into the store's typed error instead of panicking.
    ///
    /// Every caller here already returns [`FileShieldedStoreError`], and the
    /// commitment-tree mutex has always mapped `PoisonError` this way. The
    /// pending-connection sites used to `.expect(...)`, which meant that a
    /// panic caught anywhere while this lock was held turned every later
    /// claim, purge, migration, or admission call into a second panic rather
    /// than a `ShieldedStore::Error` — and through `block_on_worker` that
    /// secondary panic is re-raised into the host and can abort the process
    /// (#4313 review finding file_store.rs:1175).
    ///
    /// A poisoned lock is reported, not recovered: the interrupted writer may
    /// have left a claim-recovery row half-written, so failing closed is the
    /// safe direction — callers surface a retryable store error and the row
    /// stays on disk for the next open to rehydrate.
    fn lock_pending_conn(&self) -> Result<MutexGuard<'_, Connection>, FileShieldedStoreError> {
        self.pending_conn.lock().map_err(|e| {
            FileShieldedStoreError::Storage(format!("pending_conn mutex poisoned: {e}"))
        })
    }

    /// Make [`ShieldedStore::purge_wallet`] fail, and ONLY it, until
    /// [`allow_purge_wallet_for_tests`](Self::allow_purge_wallet_for_tests)
    /// lifts it.
    ///
    /// The purge is the one fallible step that runs AFTER a removal's commit
    /// point, so its failure branch is unreachable while the store is healthy
    /// and cannot be produced by the pre-commit admission drain either. A
    /// blunter seam (`PRAGMA query_only`) fails the admission write too, which
    /// aborts the removal BEFORE the commit point and exercises the opposite
    /// contract — hence the targeted flag.
    #[cfg(test)]
    pub(crate) fn fail_purge_wallet_for_tests(&self) {
        self.fail_purge_wallet
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Undo [`fail_purge_wallet_for_tests`](Self::fail_purge_wallet_for_tests).
    #[cfg(test)]
    pub(crate) fn allow_purge_wallet_for_tests(&self) {
        self.fail_purge_wallet
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }

    /// Whether a durable pending row exists for `id` / `activity_id`, read
    /// straight from SQLite rather than from the in-memory mirror.
    #[cfg(test)]
    pub(crate) fn has_pending_row_for_tests(
        &self,
        wallet_id: WalletId,
    ) -> Result<bool, FileShieldedStoreError> {
        let conn = self.lock_pending_conn()?;
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM shielded_pending_spends WHERE wallet_id = ?1",
                rusqlite::params![wallet_id.as_slice()],
                |row| row.get(0),
            )
            .map_err(|e| FileShieldedStoreError::Storage(format!("count pending rows: {e}")))?;
        Ok(count > 0)
    }

    fn rehydrate_pending_spends(&mut self) -> Result<(), FileShieldedStoreError> {
        let conn = self.pending_conn.lock().expect("pending_conn mutex");
        let mut stmt = conn
            .prepare(
                "SELECT wallet_id, account_index, activity_id, anchor, nullifiers, st_bytes, \
                 attempts, identity_nonce_finalized, identity_user_abandoned, \
                 private_contact_payment, anchor_height, spend_context, identity_index \
                 FROM shielded_pending_spends",
            )
            .map_err(|e| FileShieldedStoreError::Storage(format!("prepare rehydrate: {e}")))?;
        let rows = stmt
            .query_map([], |row| {
                let classifiable_st_bytes = row.get::<_, Vec<u8>>(5).ok();
                let readable_wallet_id = row
                    .get::<_, Vec<u8>>(0)
                    .ok()
                    .and_then(|bytes| <[u8; 32]>::try_from(bytes.as_slice()).ok());
                let private_contact_payment = match row.get::<_, Option<Vec<u8>>>(9) {
                    Ok(None) => None,
                    Ok(Some(bytes)) => Some(
                        PrivateContactPayment::from_bytes(&bytes)
                            .map_or(SavedPrivateContactPayment::Unreadable, |payment| {
                                SavedPrivateContactPayment::Readable(payment)
                            }),
                    ),
                    Err(_) => Some(SavedPrivateContactPayment::Unreadable),
                };
                let anchor_height = row
                    .get::<_, Option<i64>>(10)
                    .ok()
                    .flatten()
                    .and_then(|height| u64::try_from(height).ok());
                let spend_context = match row.get::<_, Option<Vec<u8>>>(11) {
                    Ok(None) => Ok(None),
                    Ok(Some(bytes)) => SpendContext::from_bytes(&bytes).map(Some).ok_or(()),
                    Err(_) => Err(()),
                };
                let decoded: rusqlite::Result<_> = (|| {
                    Ok((
                        row.get::<_, Vec<u8>>(0)?,
                        row.get::<_, u32>(1)?,
                        row.get::<_, Vec<u8>>(2)?,
                        row.get::<_, Vec<u8>>(3)?,
                        row.get::<_, Vec<u8>>(4)?,
                        row.get::<_, Vec<u8>>(5)?,
                        row.get::<_, u32>(6)?,
                        row.get::<_, i64>(7)?,
                        row.get::<_, i64>(8)?,
                        row.get::<_, Option<u32>>(12)?,
                    ))
                })();
                Ok((
                    classifiable_st_bytes,
                    readable_wallet_id,
                    private_contact_payment,
                    anchor_height,
                    spend_context,
                    decoded,
                ))
            })
            .map_err(|e| FileShieldedStoreError::Storage(format!("query rehydrate: {e}")))?;
        for row in rows {
            let (
                classifiable_st_bytes,
                readable_wallet_id,
                private_contact_payment,
                anchor_height,
                spend_context,
                decoded,
            ) = row.map_err(|e| FileShieldedStoreError::RecoveryCorrupted {
                account_index: None,
                reason: format!("cannot decode recovery row: {e}"),
            })?;
            let note_spend_kind = classifiable_st_bytes
                .as_deref()
                .and_then(Self::non_identity_note_spend_kind);
            let (
                wallet_id,
                account_index,
                activity_id,
                anchor,
                nullifiers,
                st_bytes,
                attempts,
                identity_nonce_finalized,
                identity_user_abandoned,
                identity_index,
            ) = match decoded {
                Ok(decoded) => decoded,
                Err(error) => {
                    if let Some(kind) = note_spend_kind {
                        tracing::warn!(
                            transition = kind,
                            error = %error,
                            "retaining but skipping a damaged shielded note-spend recovery row"
                        );
                        self.unloaded_note_spends.insert(readable_wallet_id);
                        if private_contact_payment.is_some() || kind == PRIVATE_DOCUMENT_CREATE_KIND
                        {
                            self.unloaded_private_contact_payments
                                .insert(readable_wallet_id);
                        }
                        continue;
                    }
                    return Err(FileShieldedStoreError::RecoveryCorrupted {
                        account_index: None,
                        reason: format!("cannot decode recovery row: {error}"),
                    });
                }
            };
            let decoded = (|| {
                let corrupted = |reason: &str| FileShieldedStoreError::RecoveryCorrupted {
                    account_index: Some(account_index),
                    reason: reason.to_owned(),
                };
                if !matches!(identity_nonce_finalized, 0 | 1)
                    || !matches!(identity_user_abandoned, 0 | 1)
                {
                    return Err(corrupted("invalid recovery-state flag"));
                }
                let identity_nonce_finalized = identity_nonce_finalized == 1;
                let identity_user_abandoned = identity_user_abandoned == 1;
                if !nullifiers.is_empty() && (identity_nonce_finalized || identity_user_abandoned) {
                    return Err(corrupted("identity recovery flags on a note-spend record"));
                }
                // Routing and account purge use the nullifier metadata. It must not
                // disguise a still-executable identity debit as a note spend merely
                // because its active recovery flags are both false.
                if !nullifiers.is_empty()
                    && matches!(
                        StateTransition::deserialize_from_bytes_trusted(&st_bytes),
                        Ok(StateTransition::ShieldFromIdentity(_))
                    )
                {
                    return Err(corrupted("identity debit contains note-spend nullifiers"));
                }
                if nullifiers.is_empty() && note_spend_kind.is_some() {
                    return Err(corrupted("note spend lists none of its nullifiers"));
                }
                let (Ok(wallet_id), Ok(activity_id), Ok(anchor)) = (
                    <[u8; 32]>::try_from(wallet_id.as_slice()),
                    <[u8; 32]>::try_from(activity_id.as_slice()),
                    <[u8; 32]>::try_from(anchor.as_slice()),
                ) else {
                    return Err(corrupted(
                        "invalid wallet, activity, or anchor identifier width",
                    ));
                };
                if nullifiers.len() % 32 != 0 {
                    return Err(corrupted("invalid nullifier width"));
                }
                let nullifiers: Vec<[u8; 32]> = nullifiers.as_chunks::<32>().0.to_vec();
                let context_unreadable = spend_context.is_err();
                if context_unreadable && (note_spend_kind.is_none() || nullifiers.is_empty()) {
                    return Err(corrupted("unreadable spend context"));
                }
                let spend_context = spend_context.unwrap_or(None);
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
                        spend_context,
                        identity_index,
                    },
                    context_unreadable,
                ))
            })();
            let (id, redrive, context_unreadable) = match decoded {
                Ok(decoded) => decoded,
                Err(error) => {
                    if let Some(kind) = note_spend_kind {
                        tracing::warn!(
                            transition = kind,
                            account_index,
                            reason = %error,
                            "retaining but skipping a damaged shielded note-spend recovery row"
                        );
                        self.unloaded_note_spends.insert(readable_wallet_id);
                        if private_contact_payment.is_some() || kind == PRIVATE_DOCUMENT_CREATE_KIND
                        {
                            self.unloaded_private_contact_payments
                                .insert(readable_wallet_id);
                        }
                        continue;
                    }
                    return Err(error);
                }
            };
            if context_unreadable {
                tracing::warn!(
                    account_index,
                    "quarantining a shielded note-spend recovery row whose spend context is \
                     unreadable: its notes stay reserved and it is never re-broadcast"
                );
                if private_contact_payment.is_some()
                    || note_spend_kind == Some(PRIVATE_DOCUMENT_CREATE_KIND)
                {
                    self.unloaded_private_contact_payments
                        .insert(readable_wallet_id);
                }
                self.subwallets
                    .entry(id)
                    .or_default()
                    .quarantine_redrive(&redrive);
                continue;
            }
            if let Some(payment) = private_contact_payment {
                self.private_contact_payments
                    .insert((id, redrive.activity_id), payment);
            }
            Self::hydrate_pending_row(self.subwallets.entry(id).or_default(), redrive);
        }
        Ok(())
    }

    fn non_identity_note_spend_kind(st_bytes: &[u8]) -> Option<&'static str> {
        let state_transition = StateTransition::deserialize_from_bytes_trusted(st_bytes).ok()?;
        if state_transition.serialize_to_bytes().ok()?.as_slice() != st_bytes {
            return None;
        }
        match state_transition {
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

    /// Read ONE `shielded_pending_spends` row — the record armed under
    /// `activity_id` in subwallet `id` — straight from SQLite.
    ///
    /// Takes a `&Connection` (a `&Transaction` derefs to one) precisely so the
    /// caller chooses the transaction it runs in:
    /// [`reserve_one_time_claim_key`] calls it inside the reservation's
    /// `BEGIN IMMEDIATE`, which is what makes "who owns this invitation" and
    /// "what record already exists for it" a single atomic answer
    /// (#4313 review finding r3767229122).
    ///
    /// A corrupt row reads as `None` with a warning, matching
    /// [`rehydrate_pending_spends`]: a row that cannot be decoded cannot be
    /// resumed either, and failing the whole claim on it would be worse than
    /// rebuilding.
    ///
    /// [`reserve_one_time_claim_key`]: ShieldedStore::reserve_one_time_claim_key
    /// [`rehydrate_pending_spends`]: Self::rehydrate_pending_spends
    fn read_pending_row(
        conn: &Connection,
        id: SubwalletId,
        activity_id: &[u8; 32],
    ) -> Result<Option<PendingRedrive>, FileShieldedStoreError> {
        let row = conn
            .query_row(
                "SELECT anchor, nullifiers, st_bytes, attempts, identity_index, \
                 identity_nonce_finalized, identity_user_abandoned, anchor_height \
                 FROM shielded_pending_spends \
                 WHERE wallet_id = ?1 AND account_index = ?2 AND activity_id = ?3",
                rusqlite::params![
                    id.wallet_id.as_slice(),
                    id.account_index,
                    activity_id.as_slice()
                ],
                |row| {
                    Ok((
                        row.get::<_, Vec<u8>>(0)?,
                        row.get::<_, Vec<u8>>(1)?,
                        row.get::<_, Vec<u8>>(2)?,
                        row.get::<_, u32>(3)?,
                        row.get::<_, Option<u32>>(4)?,
                        row.get::<_, i64>(5)?,
                        row.get::<_, i64>(6)?,
                        // A height that does not read is not known.
                        row.get::<_, Option<i64>>(7)
                            .ok()
                            .flatten()
                            .and_then(|height| u64::try_from(height).ok()),
                    ))
                },
            )
            .optional()
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("read pending claim record: {e}"))
            })?;
        let Some((
            anchor,
            nullifiers,
            st_bytes,
            attempts,
            identity_index,
            identity_nonce_finalized,
            identity_user_abandoned,
            anchor_height,
        )) = row
        else {
            return Ok(None);
        };
        let Ok(anchor) = <[u8; 32]>::try_from(anchor.as_slice()) else {
            tracing::warn!("ignoring corrupt shielded_pending_spends row (bad anchor width)");
            return Ok(None);
        };
        if nullifiers.is_empty() || nullifiers.len() % 32 != 0 {
            tracing::warn!("ignoring corrupt shielded_pending_spends row (bad nullifiers)");
            return Ok(None);
        }
        // A claim record is a note spend, and identity recovery flags on a
        // note-spend record are corrupt (as `rehydrate_pending_spends` rules).
        if identity_nonce_finalized != 0 || identity_user_abandoned != 0 {
            tracing::warn!(
                "ignoring corrupt shielded_pending_spends row (identity flags on a note spend)"
            );
            return Ok(None);
        }
        Ok(Some(PendingRedrive {
            activity_id: *activity_id,
            anchor,
            nullifiers: nullifiers
                .chunks_exact(32)
                .map(|c| <[u8; 32]>::try_from(c).expect("chunks_exact(32)"))
                .collect(),
            st_bytes,
            attempts,
            anchor_height,
            identity_nonce_finalized: false,
            identity_user_abandoned: false,
            identity_index,
            // Only one-time-key claim records are read here, and they are saved without one.
            spend_context: None,
        }))
    }

    /// Fold a durable `shielded_pending_spends` row into the in-memory mirror:
    /// re-arm the redrive record AND the note reservations its nullifiers
    /// carry, so an unconfirmed broadcast keeps its notes excluded from
    /// selection for as long as the record lives.
    ///
    /// Shared by [`rehydrate_pending_spends`] (store open) and by
    /// [`reserve_one_time_claim_key`] (a row a PEER store armed after our
    /// open), so both reach the identical in-memory shape.
    ///
    /// [`rehydrate_pending_spends`]: Self::rehydrate_pending_spends
    /// [`reserve_one_time_claim_key`]: ShieldedStore::reserve_one_time_claim_key
    fn hydrate_pending_row(sw: &mut SubwalletState, record: PendingRedrive) {
        for n in &record.nullifiers {
            sw.mark_pending(n);
            sw.set_pending_spend(n, record.anchor, record.activity_id, record.anchor_height);
        }
        sw.arm_redrive(record);
    }

    fn open_recovery_connection(
        path: &Path,
    ) -> Result<rusqlite::Connection, FileShieldedStoreError> {
        let conn = Self::open_tuned_connection(path)?;
        conn.pragma_update(None, "synchronous", "FULL")
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("PRAGMA synchronous=FULL: {e}"))
            })?;
        conn.pragma_update(None, "fullfsync", "ON")
            .map_err(|e| FileShieldedStoreError::Storage(format!("PRAGMA fullfsync=ON: {e}")))?;
        Ok(conn)
    }

    fn open_tuned_connection(path: &Path) -> Result<rusqlite::Connection, FileShieldedStoreError> {
        Self::open_connection_with_sync(path, "NORMAL")
    }

    /// Open the RECOVERY connection — the one owning `shielded_pending_spends`
    /// and the admission tables — with `synchronous=FULL` rather than the
    /// commitment tree connection's `NORMAL`.
    ///
    /// # Why this connection alone pays for FULL
    ///
    /// Under WAL, `synchronous=NORMAL` does not fsync at commit: the commit
    /// returns as soon as the frames reach the OS, so a host crash or power
    /// loss can discard a transaction that already reported success. That is
    /// the right trade for the commitment tree, where no row is user money —
    /// every commitment is chain-side authenticated and rebuildable by
    /// re-running sync from `last_synced_note_index` (see [`open_path`]).
    ///
    /// It is the WRONG trade for the row this connection writes.
    /// [`arm_redrive_under_claim`] persists a one-time-claim record whose
    /// `st_bytes` carry the RANDOMIZED padded identity id of a transition
    /// that is broadcast immediately afterwards: the padding action's dummy
    /// nullifier is generated fresh at build time and participates in the
    /// consensus id derivation, so that id exists nowhere else and is NOT
    /// re-derivable from the invitation. Losing the row after the broadcast
    /// therefore strands an identity that exists on chain, permanently and
    /// unreconstructably (#4313 review finding file_store.rs:107). FULL
    /// closes the window by fsync'ing before the commit returns.
    ///
    /// The cost lands where it is affordable: a handful of writes per claim
    /// (arm, lease renew, release) rather than the tree's millions of
    /// `append_commitment` calls. `synchronous` is per-CONNECTION, so the
    /// tree connection keeps NORMAL; `journal_mode=WAL` is per-database and
    /// shared by both.
    ///
    /// [`open_path`]: Self::open_path
    /// [`arm_redrive_under_claim`]: ShieldedStore::arm_redrive_under_claim
    // int38: superseded by v5.1-dev's `open_recovery_connection` (FULL plus
    // `fullfsync`), which now opens the recovery connection.
    #[allow(dead_code)]
    fn open_durable_connection(
        path: &Path,
    ) -> Result<rusqlite::Connection, FileShieldedStoreError> {
        Self::open_connection_with_sync(path, "FULL")
    }

    /// Shared body of [`open_tuned_connection`] and
    /// [`open_durable_connection`] — identical WAL / `temp_store` / busy-timeout
    /// setup, with the caller choosing the `synchronous` level its data needs.
    ///
    /// [`open_tuned_connection`]: Self::open_tuned_connection
    /// [`open_durable_connection`]: Self::open_durable_connection
    fn open_connection_with_sync(
        path: &Path,
        synchronous: &str,
    ) -> Result<rusqlite::Connection, FileShieldedStoreError> {
        let conn = rusqlite::Connection::open(path)
            .map_err(|e| FileShieldedStoreError::Storage(format!("open sqlite: {e}")))?;
        for (k, v) in [
            ("journal_mode", "WAL"),
            ("synchronous", synchronous),
            ("temp_store", "MEMORY"),
        ] {
            conn.pragma_update(None, k, v)
                .map_err(|e| FileShieldedStoreError::Storage(format!("PRAGMA {k}={v}: {e}")))?;
        }
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(|e| FileShieldedStoreError::Storage(format!("busy_timeout: {e}")))?;
        Ok(conn)
    }

    /// Unix millis as SQLite's native signed 64-bit integer.
    ///
    /// Saturating rather than wrapping: a caller that adds an absurd lease to
    /// `now` must produce a far-future deadline, never a negative one that
    /// would read as already expired and silently drop the fence.
    fn as_sqlite_millis(millis: u64) -> i64 {
        i64::try_from(millis).unwrap_or(i64::MAX)
    }

    /// Drop every admission whose deadline has passed.
    ///
    /// Called at the top of both admission-taking transactions, so a holder
    /// that died — process kill, cancelled coroutine — cannot block the other
    /// side forever. This is a LIVENESS backstop only: it never removes a live
    /// admission, so it cannot let a purge delete a record out from under a
    /// claim that is still running.
    fn reap_expired_admissions(
        tx: &rusqlite::Transaction<'_>,
        now_ms: u64,
    ) -> Result<(), FileShieldedStoreError> {
        tx.execute(
            "DELETE FROM shielded_lifecycle_admission WHERE expires_at <= ?1",
            rusqlite::params![Self::as_sqlite_millis(now_ms)],
        )
        .map_err(|e| FileShieldedStoreError::Storage(format!("reap expired admissions: {e}")))?;
        Ok(())
    }

    fn delete_redrive_row(
        &self,
        id: SubwalletId,
        activity_id: &[u8; 32],
    ) -> Result<(), FileShieldedStoreError> {
        let conn = self.lock_pending_conn()?;
        conn.execute(
            "DELETE FROM shielded_pending_spends \
             WHERE wallet_id = ?1 AND account_index = ?2 AND activity_id = ?3",
            rusqlite::params![
                id.wallet_id.as_slice(),
                id.account_index,
                activity_id.as_slice(),
            ],
        )
        .map_err(|e| {
            FileShieldedStoreError::Storage(format!("delete redrive row by activity: {e}"))
        })?;
        Ok(())
    }

    fn delete_redrive_rows_containing(
        &self,
        id: SubwalletId,
        nullifier: &[u8; 32],
    ) -> Result<(), FileShieldedStoreError> {
        let conn = self.lock_pending_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT activity_id, nullifiers FROM shielded_pending_spends \
                 WHERE wallet_id = ?1 AND account_index = ?2",
            )
            .map_err(|e| FileShieldedStoreError::Storage(format!("prepare redrive lookup: {e}")))?;
        let rows: Vec<(Vec<u8>, Vec<u8>)> = stmt
            .query_map(
                rusqlite::params![id.wallet_id.as_slice(), id.account_index],
                |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?)),
            )
            .map_err(|e| FileShieldedStoreError::Storage(format!("query redrive lookup: {e}")))?
            .collect::<Result<_, _>>()
            .map_err(|e| FileShieldedStoreError::Storage(format!("read redrive lookup: {e}")))?;
        drop(stmt);
        for (activity_id, nullifiers) in rows {
            if nullifiers
                .as_chunks::<32>()
                .0
                .iter()
                .any(|c| c.as_slice() == nullifier.as_slice())
            {
                conn.execute(
                    "DELETE FROM shielded_pending_spends \
                     WHERE wallet_id = ?1 AND account_index = ?2 AND activity_id = ?3",
                    rusqlite::params![id.wallet_id.as_slice(), id.account_index, activity_id],
                )
                .map_err(|e| FileShieldedStoreError::Storage(format!("delete redrive row: {e}")))?;
            }
        }
        Ok(())
    }
}

impl ShieldedStore for FileBackedShieldedStore {
    type Error = FileShieldedStoreError;

    fn save_note(&mut self, id: SubwalletId, note: &ShieldedNote) -> Result<(), Self::Error> {
        self.subwallets.entry(id).or_default().save_note(note);
        Ok(())
    }

    fn get_unspent_notes(&self, id: SubwalletId) -> Result<Vec<ShieldedNote>, Self::Error> {
        Ok(self
            .subwallets
            .get(&id)
            .map(SubwalletState::unspent_notes)
            .unwrap_or_default())
    }

    fn spendable_balance(&self, id: SubwalletId) -> Result<u64, Self::Error> {
        self.subwallets
            .get(&id)
            .map_or(Some(0), SubwalletState::spendable_balance)
            .ok_or_else(|| {
                FileShieldedStoreError::Storage("spendable shielded balance exceeds u64".into())
            })
    }

    fn get_all_notes(&self, id: SubwalletId) -> Result<Vec<ShieldedNote>, Self::Error> {
        Ok(self
            .subwallets
            .get(&id)
            .map(SubwalletState::all_notes)
            .unwrap_or_default())
    }

    fn note_spend_scan_height(&mut self, height: u64) -> Result<(), Self::Error> {
        let conn = self
            .pending_conn
            .lock()
            .map_err(|e| FileShieldedStoreError::Storage(format!("pending_conn mutex: {e}")))?;
        super::token_pool::raise_sweep_height(&conn, height)
            .map(|_| ())
            .map_err(|e| FileShieldedStoreError::Storage(e.to_string()))
    }

    fn spend_scan_height(&self) -> Result<u64, Self::Error> {
        let conn = self
            .pending_conn
            .lock()
            .map_err(|e| FileShieldedStoreError::Storage(format!("pending_conn mutex: {e}")))?;
        super::token_pool::sweep_height(&conn)
            .map_err(|e| FileShieldedStoreError::Storage(e.to_string()))
    }

    fn is_note_spent(&self, id: SubwalletId, nullifier: &[u8; 32]) -> Result<bool, Self::Error> {
        Ok(self
            .subwallets
            .get(&id)
            .is_some_and(|state| state.is_spent(nullifier)))
    }

    fn get_note(
        &self,
        id: SubwalletId,
        nullifier: &[u8; 32],
    ) -> Result<Option<ShieldedNote>, Self::Error> {
        Ok(self
            .subwallets
            .get(&id)
            .and_then(|state| state.note(nullifier))
            .cloned())
    }

    fn mark_spent(&mut self, id: SubwalletId, nullifier: &[u8; 32]) -> Result<bool, Self::Error> {
        let Some(sw) = self.subwallets.get_mut(&id) else {
            return Ok(false);
        };
        let outcome = sw.mark_spent(nullifier);
        for activity_id in &outcome.dropped_redrives {
            if let Err(e) = self.delete_redrive_row(id, activity_id) {
                tracing::warn!(
                    error = %e,
                    "redrive row deletion failed after mark_spent; a stale row may \
                     rehydrate on the next open (self-heals via reconcile/prune)"
                );
            }
            self.private_contact_payments.remove(&(id, *activity_id));
        }
        Ok(outcome.newly_spent)
    }

    fn mark_pending(&mut self, id: SubwalletId, nullifier: &[u8; 32]) -> Result<bool, Self::Error> {
        Ok(self
            .subwallets
            .entry(id)
            .or_default()
            .mark_pending(nullifier))
    }

    fn clear_pending(
        &mut self,
        id: SubwalletId,
        nullifier: &[u8; 32],
    ) -> Result<bool, Self::Error> {
        let Some(sw) = self.subwallets.get_mut(&id) else {
            return Ok(false);
        };
        let removed = sw.clear_pending(nullifier);
        if removed {
            if let Err(e) = self.delete_redrive_rows_containing(id, nullifier) {
                tracing::warn!(
                    error = %e,
                    "redrive row deletion failed after clear_pending; a stale row may \
                     rehydrate on the next open (self-heals via reconcile/prune)"
                );
            }
            self.evict_private_contact_payments(id);
        }
        Ok(removed)
    }

    fn mark_pending_by(
        &mut self,
        id: SubwalletId,
        nullifier: &[u8; 32],
        reservation: u64,
    ) -> Result<bool, Self::Error> {
        Ok(self
            .subwallets
            .entry(id)
            .or_default()
            .mark_pending_by(nullifier, reservation))
    }

    fn clear_pending_reserved_by(
        &mut self,
        id: SubwalletId,
        nullifier: &[u8; 32],
        reservation: u64,
    ) -> Result<bool, Self::Error> {
        let Some(sw) = self.subwallets.get_mut(&id) else {
            return Ok(false);
        };
        let released = sw.clear_pending_reserved_by(nullifier, reservation);
        if released {
            if let Err(e) = self.delete_redrive_rows_containing(id, nullifier) {
                tracing::warn!(
                    error = %e,
                    "redrive row deletion failed after a released reservation; a stale row \
                     may rehydrate on the next open (self-heals via reconcile/prune)"
                );
            }
            self.evict_private_contact_payments(id);
        }
        Ok(released)
    }

    fn set_pending_spend(
        &mut self,
        id: SubwalletId,
        nullifier: &[u8; 32],
        anchor: [u8; 32],
        activity_id: [u8; 32],
        anchor_height: Option<u64>,
    ) -> Result<(), Self::Error> {
        if let Some(sw) = self.subwallets.get_mut(&id) {
            sw.set_pending_spend(nullifier, anchor, activity_id, anchor_height);
        }
        Ok(())
    }

    fn note_anchor_recorded(
        &mut self,
        id: SubwalletId,
        anchor: &[u8; 32],
        height: u64,
    ) -> Result<(), Self::Error> {
        let Some(sw) = self.subwallets.get_mut(&id) else {
            return Ok(());
        };
        let Ok(durable_height) = i64::try_from(height) else {
            return Ok(());
        };
        let records = sw.redrives_without_anchor_height(anchor);
        if !records.is_empty() {
            let mut conn = self
                .pending_conn
                .lock()
                .map_err(|e| FileShieldedStoreError::Storage(format!("pending_conn mutex: {e}")))?;
            let tx = conn.transaction().map_err(|e| {
                FileShieldedStoreError::Storage(format!("begin anchor height: {e}"))
            })?;
            for activity_id in &records {
                tx.execute(
                    "UPDATE shielded_pending_spends SET anchor_height = ?4 \
                     WHERE wallet_id = ?1 AND account_index = ?2 AND activity_id = ?3 \
                     AND anchor_height IS NULL",
                    rusqlite::params![
                        id.wallet_id.as_slice(),
                        id.account_index,
                        activity_id.as_slice(),
                        durable_height,
                    ],
                )
                .map_err(|e| FileShieldedStoreError::Storage(format!("note anchor height: {e}")))?;
            }
            tx.commit().map_err(|e| {
                FileShieldedStoreError::Storage(format!("commit anchor height: {e}"))
            })?;
        }
        sw.note_anchor_recorded(anchor, height);
        Ok(())
    }

    fn stale_pending_spends(&self, id: SubwalletId) -> Result<Vec<StalePendingSpend>, Self::Error> {
        Ok(self
            .subwallets
            .get(&id)
            .map(SubwalletState::stale_pending_spends)
            .unwrap_or_default())
    }

    fn arm_redrive(&mut self, id: SubwalletId, redrive: PendingRedrive) -> Result<(), Self::Error> {
        self.arm_redrive_paying_for(id, redrive, None, &[])
    }

    fn arm_private_contact_payment(
        &mut self,
        id: SubwalletId,
        redrive: PendingRedrive,
        payment: PrivateContactPayment,
        entries: &[PrivatePaymentEntry],
        anchor_height: u64,
        store_position: Option<u64>,
    ) -> Result<(), Self::Error> {
        let records: Vec<PrivatePaymentRecord> = entries
            .iter()
            .map(|entry| PrivatePaymentRecord {
                account_index: id.account_index,
                activity_id: redrive.activity_id,
                anchor: redrive.anchor,
                anchor_height: Some(anchor_height),
                commitment: entry.commitment,
                payment,
                nullifiers: redrive.nullifiers.clone(),
                entry_hash: Some(entry.entry_hash),
                store_position,
            })
            .collect();
        self.arm_redrive_paying_for(id, redrive, Some(payment), &records)
    }

    fn private_payment_journal_open(&self, wallet_id: WalletId) -> Result<bool, Self::Error> {
        Ok(self.private_payment_journals.contains(&wallet_id))
    }

    fn open_private_payment_journal(&mut self, wallet_id: WalletId) -> Result<(), Self::Error> {
        if self.private_payment_journals.contains(&wallet_id) {
            return Ok(());
        }
        {
            let conn = self
                .pending_conn
                .lock()
                .map_err(|e| FileShieldedStoreError::Storage(format!("pending_conn mutex: {e}")))?;
            conn.execute(
                "INSERT OR IGNORE INTO shielded_private_payment_journal_wallets (wallet_id) \
                 VALUES (?1)",
                rusqlite::params![wallet_id.as_slice()],
            )
            .map_err(|e| FileShieldedStoreError::Storage(format!("open payment journal: {e}")))?;
        }
        self.private_payment_journals.insert(wallet_id);
        Ok(())
    }

    /// Fails with [`FileShieldedStoreError::RecoveryCorrupted`] when a
    /// journal record of the wallet, or one whose wallet does not read, does
    /// not read back: the pair it holds could not be restored.
    fn private_payment_journal(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<PrivatePaymentRecord>, Self::Error> {
        if self
            .unreadable_private_payment_journal
            .contains(&Some(wallet_id))
            || self.unreadable_private_payment_journal.contains(&None)
        {
            return Err(FileShieldedStoreError::RecoveryCorrupted {
                account_index: None,
                reason: "a private payment journal record of the wallet does not read back"
                    .to_string(),
            });
        }
        Ok(self
            .private_payment_journal
            .range((wallet_id, [0u8; 32])..=(wallet_id, [u8::MAX; 32]))
            .map(|(_, record)| record.clone())
            .collect())
    }

    fn journal_private_payments(
        &mut self,
        wallet_id: WalletId,
        records: &[PrivatePaymentRecord],
    ) -> Result<(), Self::Error> {
        let rows = Self::journal_rows(records)?;
        {
            let mut conn = self
                .pending_conn
                .lock()
                .map_err(|e| FileShieldedStoreError::Storage(format!("pending_conn mutex: {e}")))?;
            let tx = conn
                .transaction()
                .map_err(|e| FileShieldedStoreError::Storage(format!("begin journal: {e}")))?;
            Self::insert_journal_rows(&tx, wallet_id, &rows)?;
            tx.commit()
                .map_err(|e| FileShieldedStoreError::Storage(format!("commit journal: {e}")))?;
        }
        if !records.is_empty() {
            self.private_payment_journals.insert(wallet_id);
        }
        for record in records {
            self.private_payment_journal
                .insert((wallet_id, record.commitment), record.clone());
        }
        Ok(())
    }

    fn retire_undelivered_spend(
        &mut self,
        id: SubwalletId,
        activity_id: &[u8; 32],
        commitments: &[[u8; 32]],
    ) -> Result<bool, Self::Error> {
        if self
            .subwallets
            .get(&id)
            .and_then(|subwallet| subwallet.redrive_attempts(activity_id))
            != Some(0)
        {
            return Ok(false);
        }
        {
            let mut conn = self
                .pending_conn
                .lock()
                .map_err(|e| FileShieldedStoreError::Storage(format!("pending_conn mutex: {e}")))?;
            let tx = conn
                .transaction()
                .map_err(|e| FileShieldedStoreError::Storage(format!("begin retirement: {e}")))?;
            let retired = tx
                .execute(
                    "DELETE FROM shielded_pending_spends \
                     WHERE wallet_id = ?1 AND account_index = ?2 AND activity_id = ?3 \
                     AND attempts = 0",
                    rusqlite::params![
                        id.wallet_id.as_slice(),
                        id.account_index,
                        activity_id.as_slice(),
                    ],
                )
                .map_err(|e| FileShieldedStoreError::Storage(format!("retire redrive: {e}")))?;
            if retired != 1 {
                return Ok(false);
            }
            for commitment in commitments {
                tx.execute(
                    "DELETE FROM shielded_private_payment_journal \
                     WHERE wallet_id = ?1 AND commitment = ?2",
                    rusqlite::params![id.wallet_id.as_slice(), commitment.as_slice()],
                )
                .map_err(|e| {
                    FileShieldedStoreError::Storage(format!("discharge retired payment: {e}"))
                })?;
            }
            tx.commit()
                .map_err(|e| FileShieldedStoreError::Storage(format!("commit retirement: {e}")))?;
        }
        if let Some(subwallet) = self.subwallets.get_mut(&id) {
            subwallet.clear_redrive(activity_id);
        }
        self.private_contact_payments.remove(&(id, *activity_id));
        for commitment in commitments {
            self.private_payment_journal
                .remove(&(id.wallet_id, *commitment));
        }
        Ok(true)
    }

    fn discharge_private_payment(
        &mut self,
        wallet_id: WalletId,
        commitment: &[u8; 32],
    ) -> Result<bool, Self::Error> {
        {
            let conn = self
                .pending_conn
                .lock()
                .map_err(|e| FileShieldedStoreError::Storage(format!("pending_conn mutex: {e}")))?;
            conn.execute(
                "DELETE FROM shielded_private_payment_journal \
                 WHERE wallet_id = ?1 AND commitment = ?2",
                rusqlite::params![wallet_id.as_slice(), commitment.as_slice()],
            )
            .map_err(|e| FileShieldedStoreError::Storage(format!("discharge payment: {e}")))?;
        }
        Ok(self
            .private_payment_journal
            .remove(&(wallet_id, *commitment))
            .is_some())
    }

    /// Fails with [`FileShieldedStoreError::RecoveryCorrupted`] when a live
    /// record of the wallet carries an association that does not read back,
    /// or a damaged record of it retained without being loaded carries one:
    /// the pair that payment holds could not be restored, so the restoration
    /// fails and the wallet's holds stay.
    fn private_contact_redrives_for_wallet(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<(PendingRedrive, PrivateContactPayment)>, Self::Error> {
        if self
            .unloaded_private_contact_payments
            .contains(&Some(wallet_id))
            || self.unloaded_private_contact_payments.contains(&None)
        {
            return Err(FileShieldedStoreError::RecoveryCorrupted {
                account_index: None,
                reason: "a damaged saved payment of the wallet carries a private contact request \
                         association"
                    .to_string(),
            });
        }
        let mut payments = Vec::new();
        for (id, redrive) in self.pending_redrives_for_wallet(wallet_id)? {
            match self
                .private_contact_payments
                .get(&(id, redrive.activity_id))
            {
                None => {}
                Some(SavedPrivateContactPayment::Readable(payment)) => {
                    payments.push((redrive, *payment));
                }
                Some(SavedPrivateContactPayment::Unreadable) => {
                    return Err(FileShieldedStoreError::RecoveryCorrupted {
                        account_index: Some(id.account_index),
                        reason: "the private contact request a saved payment pays for does not \
                                 decode"
                            .to_string(),
                    });
                }
            }
        }
        Ok(payments)
    }

    fn pending_redrives(&self, id: SubwalletId) -> Result<Vec<PendingRedrive>, Self::Error> {
        Ok(self
            .subwallets
            .get(&id)
            .map(SubwalletState::pending_redrives)
            .unwrap_or_default())
    }

    fn pending_redrives_for_wallet(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<(SubwalletId, PendingRedrive)>, Self::Error> {
        Ok(self
            .subwallets
            .iter()
            .filter(|(id, _)| id.wallet_id == wallet_id)
            .flat_map(|(id, subwallet)| {
                subwallet
                    .pending_redrives()
                    .into_iter()
                    .map(|redrive| (*id, redrive))
            })
            .collect())
    }

    fn bump_redrive_attempts(
        &mut self,
        id: SubwalletId,
        activity_id: &[u8; 32],
    ) -> Result<u32, Self::Error> {
        let Some(next) = self
            .subwallets
            .get(&id)
            .and_then(|sw| sw.redrive_attempts(activity_id))
            .map(|attempts| attempts.saturating_add(1))
        else {
            return Ok(0);
        };
        {
            let conn = self.lock_pending_conn()?;
            conn.execute(
                "UPDATE shielded_pending_spends SET attempts = ?4 \
                 WHERE wallet_id = ?1 AND account_index = ?2 AND activity_id = ?3",
                rusqlite::params![
                    id.wallet_id.as_slice(),
                    id.account_index,
                    activity_id.as_slice(),
                    next,
                ],
            )
            .map_err(|e| FileShieldedStoreError::Storage(format!("bump redrive attempts: {e}")))?;
        }
        let attempts = self
            .subwallets
            .get_mut(&id)
            .map(|sw| sw.bump_redrive_attempts(activity_id))
            .unwrap_or(0);
        Ok(attempts)
    }

    fn clear_redrive(
        &mut self,
        id: SubwalletId,
        activity_id: &[u8; 32],
    ) -> Result<(), Self::Error> {
        self.delete_redrive_row(id, activity_id)?;
        if let Some(sw) = self.subwallets.get_mut(&id) {
            sw.clear_redrive(activity_id);
        }
        self.private_contact_payments.remove(&(id, *activity_id));
        Ok(())
    }

    fn record_outgoing_note(
        &mut self,
        id: SubwalletId,
        note: &ShieldedOutgoingNote,
    ) -> Result<bool, Self::Error> {
        Ok(self
            .subwallets
            .entry(id)
            .or_default()
            .record_outgoing_note(note))
    }

    fn get_outgoing_notes(
        &self,
        id: SubwalletId,
    ) -> Result<Vec<ShieldedOutgoingNote>, Self::Error> {
        Ok(self
            .subwallets
            .get(&id)
            .map(SubwalletState::outgoing_notes)
            .unwrap_or_default())
    }

    fn save_activity(
        &mut self,
        id: SubwalletId,
        entry: &super::activity::ShieldedActivityEntry,
    ) -> Result<(), Self::Error> {
        self.subwallets.entry(id).or_default().save_activity(entry);
        Ok(())
    }

    fn get_activity(
        &self,
        id: SubwalletId,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<super::activity::ShieldedActivityEntry>, Self::Error> {
        Ok(self
            .subwallets
            .get(&id)
            .map(|sw| sw.activity_page(offset, limit))
            .unwrap_or_default())
    }

    fn get_activity_by_entry_id(
        &self,
        id: SubwalletId,
        entry_id: &[u8; 32],
    ) -> Result<Option<super::activity::ShieldedActivityEntry>, Self::Error> {
        Ok(self
            .subwallets
            .get(&id)
            .and_then(|sw| sw.activity_by_id(entry_id)))
    }

    fn get_activity_ids(
        &self,
        id: SubwalletId,
    ) -> Result<std::collections::BTreeSet<[u8; 32]>, Self::Error> {
        Ok(self
            .subwallets
            .get(&id)
            .map(SubwalletState::activity_ids)
            .unwrap_or_default())
    }

    fn append_commitment(&mut self, cmx: &[u8; 32], marked: bool) -> Result<(), Self::Error> {
        let retention: Retention<u32> = if marked {
            Retention::Marked
        } else {
            Retention::Ephemeral
        };
        let mut tree = self
            .tree
            .lock()
            .map_err(|e| FileShieldedStoreError::Storage(format!("tree mutex poisoned: {e}")))?;
        tree.append(*cmx, retention)
            .map_err(|e| FileShieldedStoreError::Storage(format!("append commitment: {e}")))
    }

    fn checkpoint_tree(&mut self, checkpoint_id: u32) -> Result<(), Self::Error> {
        let mut tree = self
            .tree
            .lock()
            .map_err(|e| FileShieldedStoreError::Storage(format!("tree mutex poisoned: {e}")))?;
        tree.checkpoint(checkpoint_id)
            .map(|_| ())
            .map_err(|e| FileShieldedStoreError::Storage(format!("checkpoint tree: {e}")))
    }

    fn tree_anchor(&self) -> Result<[u8; 32], Self::Error> {
        let tree = self
            .tree
            .lock()
            .map_err(|e| FileShieldedStoreError::Storage(format!("tree mutex poisoned: {e}")))?;
        tree.anchor()
            .map(|a| a.to_bytes())
            .map_err(|e| FileShieldedStoreError::Storage(format!("read tree anchor: {e}")))
    }

    fn witness_at_depth(
        &self,
        position: u64,
        depth: usize,
    ) -> Result<Option<grovedb_commitment_tree::MerklePath>, Self::Error> {
        let checkpoint: Option<Option<u64>> = {
            let conn = self.pending_conn.lock().map_err(|e| {
                FileShieldedStoreError::Storage(format!("recovery connection mutex poisoned: {e}"))
            })?;
            conn.query_row(
                "SELECT position FROM commitment_tree_checkpoints \
                 ORDER BY checkpoint_id DESC LIMIT 1 OFFSET ?1",
                [depth as i64],
                |row| row.get::<_, Option<i64>>(0),
            )
            .optional()
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("read checkpoint at depth {depth}: {e}"))
            })?
            .map(|covered| covered.map(|p| p as u64))
        };
        let covered = match checkpoint {
            Some(Some(covered)) => position <= covered,
            None | Some(None) => false,
        };
        if !covered {
            let size = self.tree_size()?;
            if position >= size {
                return Err(FileShieldedStoreError::Storage(format!(
                    "note position {position} is not in the commitment tree (size {size})"
                )));
            }
            return Ok(None);
        }

        let tree = self
            .tree
            .lock()
            .map_err(|e| FileShieldedStoreError::Storage(format!("tree mutex poisoned: {e}")))?;
        tree.witness(Position::from(position), depth).map_err(|e| {
            FileShieldedStoreError::Storage(format!("witness({position}, depth {depth}): {e}"))
        })
    }

    fn tree_size(&self) -> Result<u64, Self::Error> {
        let tree = self
            .tree
            .lock()
            .map_err(|e| FileShieldedStoreError::Storage(format!("tree mutex poisoned: {e}")))?;
        let size = tree
            .max_leaf_position()
            .map_err(|e| FileShieldedStoreError::Storage(format!("read tree size: {e}")))?
            .map(|p| u64::from(p) + 1)
            .unwrap_or(0);
        Ok(size)
    }

    fn last_synced_note_index(&self, id: SubwalletId) -> Result<u64, Self::Error> {
        Ok(self
            .subwallets
            .get(&id)
            .map(|sw| sw.last_synced_index)
            .unwrap_or(0))
    }

    fn set_last_synced_note_index(
        &mut self,
        id: SubwalletId,
        index: u64,
    ) -> Result<(), Self::Error> {
        let state = self.subwallets.entry(id).or_default();
        state.last_synced_index = index;
        state.last_scanned_index = Some(index);
        state.balance_source = ShieldedBalanceSource::ScannedThisSession;
        Ok(())
    }

    fn purge_wallet(&mut self, wallet_id: WalletId) -> Result<(), Self::Error> {
        #[cfg(test)]
        if self
            .fail_purge_wallet
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(FileShieldedStoreError::Storage(
                "purge pending spends for wallet: injected test failure".to_string(),
            ));
        }
        {
            let mut conn = self.lock_pending_conn()?;
            let tx = conn
                .transaction()
                .map_err(|e| FileShieldedStoreError::Storage(format!("begin wallet purge: {e}")))?;
            tx.execute(
                "DELETE FROM shielded_pending_spends WHERE wallet_id = ?1",
                rusqlite::params![wallet_id.as_slice()],
            )
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("purge pending spends for wallet: {e}"))
            })?;
            tip_recipients::purge_wallet(&tx, wallet_id).map_err(|e| {
                FileShieldedStoreError::Storage(format!("purge tip recipients for wallet: {e}"))
            })?;
            tx.commit().map_err(|e| {
                FileShieldedStoreError::Storage(format!("commit wallet purge: {e}"))
            })?;
        }
        {
            let mut conn = self.pending_conn.lock().expect("pending_conn mutex");
            super::token_pool::purge_wallet(&mut conn, wallet_id).map_err(|e| {
                FileShieldedStoreError::Storage(format!("purge token pools for wallet: {e}"))
            })?;
        }
        self.subwallets.retain(|id, _| id.wallet_id != wallet_id);
        self.private_contact_payments
            .retain(|(id, _), _| id.wallet_id != wallet_id);
        self.unloaded_private_contact_payments
            .remove(&Some(wallet_id));
        self.unloaded_note_spends.remove(&Some(wallet_id));
        Ok(())
    }

    fn purge_subwallet(&mut self, id: SubwalletId) -> Result<(), Self::Error> {
        {
            let conn = self.lock_pending_conn()?;
            conn.execute(
                "DELETE FROM shielded_pending_spends \
                 WHERE wallet_id = ?1 AND account_index = ?2 \
                   AND length(nullifiers) > 0",
                rusqlite::params![id.wallet_id.as_slice(), id.account_index],
            )
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("purge pending spends for subwallet: {e}"))
            })?;
        }
        {
            let mut conn = self.pending_conn.lock().expect("pending_conn mutex");
            super::token_pool::purge_subwallet(&mut conn, id).map_err(|e| {
                FileShieldedStoreError::Storage(format!("purge token pools for subwallet: {e}"))
            })?;
        }
        let identity_redrives = self
            .subwallets
            .get(&id)
            .map(SubwalletState::identity_redrives)
            .unwrap_or_default();
        self.subwallets.remove(&id);
        if !identity_redrives.is_empty() {
            let retained = self.subwallets.entry(id).or_default();
            for redrive in identity_redrives {
                retained.arm_redrive(redrive);
            }
        }
        self.evict_private_contact_payments(id);
        Ok(())
    }

    fn purge_all_subwallets(&mut self) -> Result<(), Self::Error> {
        {
            let conn = self.lock_pending_conn()?;
            conn.execute("DELETE FROM shielded_pending_spends", [])
                .map_err(|e| {
                    FileShieldedStoreError::Storage(format!("purge all pending spends: {e}"))
                })?;
        }
        {
            let mut conn = self.pending_conn.lock().expect("pending_conn mutex");
            super::token_pool::purge_all(&mut conn).map_err(|e| {
                FileShieldedStoreError::Storage(format!("purge all token pools: {e}"))
            })?;
        }
        self.subwallets.clear();
        self.private_contact_payments.clear();
        self.unloaded_private_contact_payments.clear();
        self.unloaded_note_spends.clear();
        Ok(())
    }

    fn legacy_anchor_tree_bound(&self) -> Option<u64> {
        self.legacy_anchor_tree_bound
    }

    fn record_wallet_removal(&mut self, wallet_id: WalletId) -> Result<(), Self::Error> {
        // `INSERT OR REPLACE`, not `INSERT`: re-recording a tombstone that is
        // already there is the normal case for a wallet whose purge has failed
        // more than once, and must not be an error.
        //
        // Deliberately NOT gated by the `fail_purge_wallet` test injection —
        // this row exists precisely to outlive a failed (or interrupted) purge,
        // so it has to be written by an operation that does not share the
        // purge's fate (#4313 review finding 5ca995a0d2aa).
        let conn = self.lock_pending_conn()?;
        conn.execute(
            "INSERT OR REPLACE INTO shielded_wallet_removal (wallet_id, recorded_at) \
             VALUES (?1, ?2)",
            rusqlite::params![
                wallet_id.as_slice(),
                super::store::admission_now_ms() as i64
            ],
        )
        .map_err(|e| {
            FileShieldedStoreError::Storage(format!("record wallet removal tombstone: {e}"))
        })?;
        Ok(())
    }

    fn clear_wallet_removal(&mut self, wallet_id: WalletId) -> Result<(), Self::Error> {
        let conn = self.lock_pending_conn()?;
        conn.execute(
            "DELETE FROM shielded_wallet_removal WHERE wallet_id = ?1",
            rusqlite::params![wallet_id.as_slice()],
        )
        .map_err(|e| {
            FileShieldedStoreError::Storage(format!("clear wallet removal tombstone: {e}"))
        })?;
        Ok(())
    }

    fn outstanding_wallet_removals(&self) -> Result<Vec<WalletId>, Self::Error> {
        let conn = self.lock_pending_conn()?;
        let mut stmt = conn
            .prepare("SELECT wallet_id FROM shielded_wallet_removal ORDER BY wallet_id")
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!(
                    "prepare wallet removal tombstone read: {e}"
                ))
            })?;
        let rows = stmt
            .query_map([], |row| row.get::<_, Vec<u8>>(0))
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("read wallet removal tombstones: {e}"))
            })?;
        let mut out = Vec::new();
        for row in rows {
            let raw = row
                .map_err(|e| FileShieldedStoreError::Storage(format!("wallet removal row: {e}")))?;
            match WalletId::try_from(raw.as_slice()) {
                Ok(wallet_id) => out.push(wallet_id),
                // A corrupt id cannot be purged (there is no wallet to scope
                // the purge to), and returning `Err` for it would wedge every
                // later pass behind a row that can never be resolved. Drop it
                // from the result and say so, exactly as the pending-spends
                // rehydrate does for its corrupt rows.
                Err(_) => tracing::warn!(
                    width = raw.len(),
                    "ignoring corrupt shielded_wallet_removal row (bad wallet_id width)"
                ),
            }
        }
        Ok(out)
    }

    fn reset_commitment_tree(&mut self) -> Result<(), Self::Error> {
        let size = self.tree_size()?;
        self.raise_largest_tree_size(size)?;
        // The `ClientPersistentCommitmentTree` wrapper owns its
        // `Connection` and exposes no public truncate (only the inner
        // `SqliteShardStore` has `truncate_shards`). A full reset
        // therefore (1) wipes the four `commitment_tree_*` tables on a
        // fresh connection, then (2) rebuilds the wrapper over the now
        // empty DB so the in-memory shardtree frontier/cap reflect the
        // empty state. Reopening — rather than mutating the live tree —
        // is what guarantees `tree_size()` reads back 0: the wrapper
        // caches frontier nodes that a bare `DELETE` wouldn't clear.
        let mut tree = self
            .tree
            .lock()
            .map_err(|e| FileShieldedStoreError::Storage(format!("tree mutex poisoned: {e}")))?;

        {
            let conn = Self::open_tuned_connection(&self.path)?;
            conn.execute_batch(
                "DELETE FROM commitment_tree_checkpoint_marks_removed;
                 DELETE FROM commitment_tree_checkpoints;
                 DELETE FROM commitment_tree_shards;
                 DELETE FROM commitment_tree_cap;",
            )
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("reset commitment tree tables: {e}"))
            })?;

            // Checkpoint with TRUNCATE before closing: a crash can skip the clean-close
            // checkpoint. Clear must leave the main database empty, not just append deletions to
            // the WAL.
            conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
                .map_err(|e| {
                    FileShieldedStoreError::Storage(format!("checkpoint after tree reset: {e}"))
                })?;
        }

        let conn = Self::open_tuned_connection(&self.path)?;
        *tree = ClientPersistentCommitmentTree::open(conn, self.max_checkpoints)
            .map_err(|e| FileShieldedStoreError::Storage(format!("reopen commitment tree: {e}")))?;
        Ok(())
    }

    // ── Lifecycle admission ────────────────────────────────────────────
    //
    // Every method below runs its whole check-and-write inside ONE
    // `BEGIN IMMEDIATE` transaction. That is the entire correctness argument:
    // SQLite admits a single write transaction at a time across every
    // connection AND every process on the file, so `begin_claim_admission` and
    // `begin_destructive_admission` are totally ordered even between two
    // `FileBackedShieldedStore` instances that share nothing else. See
    // `store::LifecycleAdmission` for both orders and why each is safe.
    //
    // `busy_timeout` (5 s, set in `open_tuned_connection`) absorbs contention;
    // no transaction here spans an await, a scan, a proof or a broadcast.

    fn begin_claim_admission(
        &mut self,
        wallet_id: WalletId,
        token: AdmissionToken,
        now_ms: u64,
        lease_ms: u64,
    ) -> Result<bool, Self::Error> {
        let mut conn = self.lock_pending_conn()?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| FileShieldedStoreError::Storage(format!("begin claim admission: {e}")))?;
        Self::reap_expired_admissions(&tx, now_ms)?;
        // A store-wide barrier (`wallet_id IS NULL`, from `clear`) covers every
        // wallet; a scoped one covers only its own.
        let blocked: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM shielded_lifecycle_admission \
                 WHERE destructive = 1 AND (wallet_id IS NULL OR wallet_id = ?1)",
                rusqlite::params![wallet_id.as_slice()],
                |row| row.get(0),
            )
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("read destructive barriers: {e}"))
            })?;
        if blocked > 0 {
            // Return WITHOUT committing: dropping the `Transaction` rolls it
            // back, so a refused claim leaves no lease row and no half-open
            // admission behind (the reap above is rolled back with it, which
            // is harmless — the next admission call reaps again).
            return Ok(false);
        }
        tx.execute(
            "INSERT OR REPLACE INTO shielded_lifecycle_admission \
             (token, destructive, wallet_id, expires_at) VALUES (?1, 0, ?2, ?3)",
            rusqlite::params![
                token.0.as_slice(),
                wallet_id.as_slice(),
                Self::as_sqlite_millis(now_ms.saturating_add(lease_ms)),
            ],
        )
        .map_err(|e| FileShieldedStoreError::Storage(format!("insert claim lease: {e}")))?;
        tx.commit()
            .map_err(|e| FileShieldedStoreError::Storage(format!("commit claim admission: {e}")))?;
        Ok(true)
    }

    fn renew_claim_admission(
        &mut self,
        token: AdmissionToken,
        now_ms: u64,
        lease_ms: u64,
    ) -> Result<bool, Self::Error> {
        // IMMEDIATE, like every other lease write: SQLite's one-writer rule is
        // what totally orders this against a purge taking its barrier, so the
        // renewal either lands before the barrier or loses to it — never
        // half-applies. UPDATE ... WHERE expires_at > now deliberately refuses
        // to resurrect a lapsed lease; see the trait docs.
        let mut conn = self.lock_pending_conn()?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("begin claim lease renewal: {e}"))
            })?;
        let updated = tx
            .execute(
                "UPDATE shielded_lifecycle_admission SET expires_at = ?1 \
                 WHERE token = ?2 AND destructive = 0 AND expires_at > ?3",
                rusqlite::params![
                    Self::as_sqlite_millis(now_ms.saturating_add(lease_ms)),
                    token.0.as_slice(),
                    Self::as_sqlite_millis(now_ms)
                ],
            )
            .map_err(|e| FileShieldedStoreError::Storage(format!("renew claim lease: {e}")))?;
        if updated > 0 {
            // Keep the claim-key reservation in lockstep with the lease that
            // owns it, in the SAME transaction — a long claim must not lose its
            // invitation to expiry while its lease is being kept alive.
            tx.execute(
                "UPDATE shielded_one_time_claim_reservation SET expires_at = ?1 WHERE token = ?2",
                rusqlite::params![
                    Self::as_sqlite_millis(now_ms.saturating_add(lease_ms)),
                    token.0.as_slice(),
                ],
            )
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("renew claim-key reservation: {e}"))
            })?;
        }
        tx.commit().map_err(|e| {
            FileShieldedStoreError::Storage(format!("commit claim lease renewal: {e}"))
        })?;
        Ok(updated > 0)
    }

    fn reserve_one_time_claim_key(
        &mut self,
        claim_records_id: SubwalletId,
        claim_record_key: [u8; 32],
        token: AdmissionToken,
        now_ms: u64,
        lease_ms: u64,
    ) -> Result<ClaimKeyReservationOutcome, Self::Error> {
        let wallet_id = claim_records_id.wallet_id;
        // BEGIN IMMEDIATE, like every other admission write. SQLite admits one
        // writer at a time across every connection AND every process on the
        // file, so the reap + insert-if-absent + read-back + pending-row read
        // below is one totally ordered step even between two
        // `FileBackedShieldedStore` instances that share nothing but the path.
        // That total order is what makes "exactly one caller sees `Acquired`"
        // true rather than probable — and what lets the pending row come back
        // with it (#4313 review finding r3767229122).
        let (reservation, pending) = {
            let mut conn = self.lock_pending_conn()?;
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(|e| {
                    FileShieldedStoreError::Storage(format!("begin claim-key reservation: {e}"))
                })?;
            // Reap first, so a claimant that died without releasing cannot hold
            // an invitation hostage past its lease.
            tx.execute(
                "DELETE FROM shielded_one_time_claim_reservation WHERE expires_at <= ?1",
                rusqlite::params![Self::as_sqlite_millis(now_ms)],
            )
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("reap claim-key reservations: {e}"))
            })?;
            // ON CONFLICT DO NOTHING, never OR REPLACE: losing this insert must
            // leave the winner's row byte-for-byte untouched. The rowcount
            // decides the outcome, and the read-back below reports the durable
            // truth either way.
            let inserted = tx
                .execute(
                    "INSERT INTO shielded_one_time_claim_reservation \
                     (wallet_id, claim_record_key, token, expires_at) VALUES (?1, ?2, ?3, ?4) \
                     ON CONFLICT (wallet_id, claim_record_key) DO NOTHING",
                    rusqlite::params![
                        wallet_id.as_slice(),
                        claim_record_key.as_slice(),
                        token.0.as_slice(),
                        Self::as_sqlite_millis(now_ms.saturating_add(lease_ms)),
                    ],
                )
                .map_err(|e| {
                    FileShieldedStoreError::Storage(format!("insert claim-key reservation: {e}"))
                })?;
            let reservation = if inserted > 0 {
                ClaimKeyReservation::Acquired
            } else {
                // Query the DURABLE row rather than assuming the conflict was
                // someone else's: our own token re-entering is idempotent (and
                // re-stamps), anyone else's is a genuine loss.
                let (holder, expires_at): (Vec<u8>, i64) = tx
                    .query_row(
                        "SELECT token, expires_at FROM shielded_one_time_claim_reservation \
                         WHERE wallet_id = ?1 AND claim_record_key = ?2",
                        rusqlite::params![wallet_id.as_slice(), claim_record_key.as_slice()],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .map_err(|e| {
                        FileShieldedStoreError::Storage(format!("read claim-key reservation: {e}"))
                    })?;
                let holder = <[u8; 16]>::try_from(holder.as_slice()).map_err(|_| {
                    FileShieldedStoreError::Storage(
                        "corrupt claim-key reservation row (bad token width)".to_string(),
                    )
                })?;
                if holder == token.0 {
                    tx.execute(
                        "UPDATE shielded_one_time_claim_reservation SET expires_at = ?1 \
                         WHERE wallet_id = ?2 AND claim_record_key = ?3",
                        rusqlite::params![
                            Self::as_sqlite_millis(now_ms.saturating_add(lease_ms)),
                            wallet_id.as_slice(),
                            claim_record_key.as_slice(),
                        ],
                    )
                    .map_err(|e| {
                        FileShieldedStoreError::Storage(format!(
                            "re-stamp claim-key reservation: {e}"
                        ))
                    })?;
                    ClaimKeyReservation::Acquired
                } else {
                    ClaimKeyReservation::Held {
                        holder: AdmissionToken(holder),
                        expires_at: expires_at.max(0) as u64,
                    }
                }
            };
            // The pending-claim row, read from SQLITE in this same transaction
            // (#4313 review finding r3767229122). It deliberately does NOT come
            // from `self.subwallets`: that mirror is hydrated once at store
            // open, so a row a PEER store armed after our open is invisible in
            // it. A claimant that trusted the mirror would see "no record",
            // build a second transition with a different padded identity id,
            // and `arm_redrive_under_claim` would replace the peer's only
            // recovery handle for an identity already on the wire.
            let pending = Self::read_pending_row(&tx, claim_records_id, &claim_record_key)?;
            tx.commit().map_err(|e| {
                FileShieldedStoreError::Storage(format!("commit claim-key reservation: {e}"))
            })?;
            (reservation, pending)
        };
        // Fold the durable row into this instance's mirror so every later
        // in-memory read (`pending_redrives`, `bump_redrive_attempts`,
        // `clear_redrive`) agrees with disk for the rest of this claim. Without
        // it the resume path would arm and clear against a map that never knew
        // the record existed.
        if let Some(record) = pending.clone() {
            Self::hydrate_pending_row(self.subwallets.entry(claim_records_id).or_default(), record);
        }
        Ok(ClaimKeyReservationOutcome {
            reservation,
            pending,
        })
    }

    fn arm_redrive_under_claim(
        &mut self,
        id: SubwalletId,
        redrive: PendingRedrive,
        token: AdmissionToken,
        now_ms: u64,
        lease_ms: u64,
    ) -> Result<bool, Self::Error> {
        {
            let mut conn = self.lock_pending_conn()?;
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(|e| {
                    FileShieldedStoreError::Storage(format!("begin armed claim write: {e}"))
                })?;
            // The claim-key gate, in the SAME transaction as the write it
            // guards: a live reservation for this exact record key under a
            // DIFFERENT token means another claimant owns this invitation, and
            // the `INSERT OR REPLACE` below would overwrite its byte-exact
            // recovery row. Refusing here is what makes that clobber
            // structurally impossible rather than merely unreachable
            // (#4313 review finding cr-9d0e1a44). Ordinary spend redrives take
            // no reservation, so the count is 0 and the gate is a no-op.
            let foreign_hold: i64 = tx
                .query_row(
                    "SELECT COUNT(*) FROM shielded_one_time_claim_reservation \
                     WHERE wallet_id = ?1 AND claim_record_key = ?2 AND expires_at > ?3 \
                       AND token != ?4",
                    rusqlite::params![
                        id.wallet_id.as_slice(),
                        redrive.activity_id.as_slice(),
                        Self::as_sqlite_millis(now_ms),
                        token.0.as_slice(),
                    ],
                    |row| row.get(0),
                )
                .map_err(|e| {
                    FileShieldedStoreError::Storage(format!("read claim-key reservation: {e}"))
                })?;
            if foreign_hold > 0 {
                return Ok(false);
            }
            let live: i64 = tx
                .query_row(
                    "SELECT COUNT(*) FROM shielded_lifecycle_admission \
                     WHERE token = ?1 AND destructive = 0 AND expires_at > ?2",
                    rusqlite::params![token.0.as_slice(), Self::as_sqlite_millis(now_ms)],
                    |row| row.get(0),
                )
                .map_err(|e| FileShieldedStoreError::Storage(format!("read claim lease: {e}")))?;
            if live == 0 {
                // Lease gone (expired, or released). Write NOTHING and let the
                // caller fail closed — arming a record the store is no longer
                // holding open for us is how an in-flight claim loses its only
                // recovery handle.
                return Ok(false);
            }
            let nullifier_blob: Vec<u8> = redrive.nullifiers.iter().flatten().copied().collect();
            tx.execute(
                "INSERT OR REPLACE INTO shielded_pending_spends \
                 (wallet_id, account_index, activity_id, anchor, nullifiers, st_bytes, attempts, \
                  identity_index, anchor_height) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                rusqlite::params![
                    id.wallet_id.as_slice(),
                    id.account_index,
                    redrive.activity_id.as_slice(),
                    redrive.anchor.as_slice(),
                    nullifier_blob,
                    redrive.st_bytes,
                    redrive.attempts,
                    redrive.identity_index,
                    redrive
                        .anchor_height
                        .and_then(|height| i64::try_from(height).ok()),
                ],
            )
            .map_err(|e| FileShieldedStoreError::Storage(format!("persist claim record: {e}")))?;
            // Re-stamp in the SAME transaction, so the lease that admitted this
            // write is the one that covers the broadcast which follows it.
            tx.execute(
                "UPDATE shielded_lifecycle_admission SET expires_at = ?2 WHERE token = ?1",
                rusqlite::params![
                    token.0.as_slice(),
                    Self::as_sqlite_millis(now_ms.saturating_add(lease_ms)),
                ],
            )
            .map_err(|e| FileShieldedStoreError::Storage(format!("restamp claim lease: {e}")))?;
            // The reservation rides the same re-stamp, for the same reason: the
            // window that protects the record it guards must run from here.
            tx.execute(
                "UPDATE shielded_one_time_claim_reservation SET expires_at = ?2 WHERE token = ?1",
                rusqlite::params![
                    token.0.as_slice(),
                    Self::as_sqlite_millis(now_ms.saturating_add(lease_ms)),
                ],
            )
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("restamp claim-key reservation: {e}"))
            })?;
            tx.commit().map_err(|e| {
                FileShieldedStoreError::Storage(format!("commit armed claim write: {e}"))
            })?;
        }
        self.subwallets.entry(id).or_default().arm_redrive(redrive);
        Ok(true)
    }

    fn end_claim_admission(&mut self, token: AdmissionToken) -> Result<(), Self::Error> {
        // Lease and claim-key reservation drop together, in one transaction:
        // releasing the lease while leaving the key reserved would block the
        // next claimant of this invitation for a full lease period for no
        // reason, and releasing the key first would let a second claimant in
        // while this one still holds the lease.
        let mut conn = self.lock_pending_conn()?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("begin claim lease release: {e}"))
            })?;
        tx.execute(
            "DELETE FROM shielded_lifecycle_admission WHERE token = ?1 AND destructive = 0",
            rusqlite::params![token.0.as_slice()],
        )
        .map_err(|e| FileShieldedStoreError::Storage(format!("release claim lease: {e}")))?;
        tx.execute(
            "DELETE FROM shielded_one_time_claim_reservation WHERE token = ?1",
            rusqlite::params![token.0.as_slice()],
        )
        .map_err(|e| {
            FileShieldedStoreError::Storage(format!("release claim-key reservation: {e}"))
        })?;
        tx.commit().map_err(|e| {
            FileShieldedStoreError::Storage(format!("commit claim lease release: {e}"))
        })?;
        Ok(())
    }

    fn begin_destructive_admission(
        &mut self,
        scope: Option<WalletId>,
        token: AdmissionToken,
        now_ms: u64,
        barrier_ms: u64,
    ) -> Result<usize, Self::Error> {
        let mut conn = self.lock_pending_conn()?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("begin destructive admission: {e}"))
            })?;
        Self::reap_expired_admissions(&tx, now_ms)?;
        let scope_bytes = scope.map(|id| id.to_vec());
        // Barrier first, count second, one transaction: a claim is either
        // refused by the barrier or counted here, never both and never neither.
        tx.execute(
            "INSERT OR REPLACE INTO shielded_lifecycle_admission \
             (token, destructive, wallet_id, expires_at) VALUES (?1, 1, ?2, ?3)",
            rusqlite::params![
                token.0.as_slice(),
                scope_bytes,
                Self::as_sqlite_millis(now_ms.saturating_add(barrier_ms)),
            ],
        )
        .map_err(|e| FileShieldedStoreError::Storage(format!("insert destructive barrier: {e}")))?;
        // `?1 IS NULL` makes a store-wide purge count every wallet's claims.
        let live: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM shielded_lifecycle_admission \
                 WHERE destructive = 0 AND (?1 IS NULL OR wallet_id = ?1)",
                rusqlite::params![scope_bytes],
                |row| row.get(0),
            )
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("count live claim leases: {e}"))
            })?;
        tx.commit().map_err(|e| {
            FileShieldedStoreError::Storage(format!("commit destructive admission: {e}"))
        })?;
        Ok(live.max(0) as usize)
    }

    fn end_destructive_admission(&mut self, token: AdmissionToken) -> Result<(), Self::Error> {
        let conn = self.lock_pending_conn()?;
        conn.execute(
            "DELETE FROM shielded_lifecycle_admission WHERE token = ?1 AND destructive = 1",
            rusqlite::params![token.0.as_slice()],
        )
        .map_err(|e| {
            FileShieldedStoreError::Storage(format!("release destructive barrier: {e}"))
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
