//! File-backed `ShieldedStore` impl.

use crate::WalletResult;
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
use rusqlite::OptionalExtension;
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use super::balance::{ShieldedBalanceSource, ShieldedLocalAccountBalance};
use super::store::{
    PendingRedrive, PrivateContactPayment, PrivatePaymentEntry, PrivatePaymentRecord, ShieldedNote,
    ShieldedOutgoingNote, ShieldedStore, SpendContext, StalePendingSpend, SubwalletId,
    SubwalletState,
};
use super::tip_recipients::{self, ConfirmedTipRecipient};
use crate::changeset::ShieldedSubwalletStartState;
use crate::error::PlatformWalletError;
use crate::wallet::identity::network::{PendingBatch, PendingBatchStore};
use crate::wallet::platform_wallet::WalletId;
use dpp::prelude::Identifier;

const PRIVATE_DOCUMENT_CREATE_KIND: &str = "private document create from shielded pool";

type JournalRow = ([u8; 32], Vec<u8>);

fn scan_ledger_digest(
    fvk: &[u8; 96],
    index: u64,
    notes: &[ShieldedNote],
    outgoing: &[ShieldedOutgoingNote],
) -> [u8; 32] {
    let receipts: BTreeSet<_> = notes
        .iter()
        .filter(|note| note.position < index)
        .map(|note| (note.position, note.cmx, note.nullifier))
        .collect();
    let mut digest = Sha256::new();
    digest.update(fvk);
    digest.update((receipts.len() as u64).to_le_bytes());
    for (position, cmx, nullifier) in receipts {
        digest.update(position.to_le_bytes());
        digest.update(cmx);
        digest.update(nullifier);
    }
    let outgoing: BTreeSet<_> = outgoing.iter().map(|note| note.cmx).collect();
    for cmx in outgoing {
        digest.update(cmx);
    }
    digest.finalize().into()
}

fn spent_nullifiers_below(notes: &[ShieldedNote], index: u64) -> impl Iterator<Item = &[u8; 32]> {
    notes
        .iter()
        .filter(move |note| note.position < index && note.is_spent)
        .map(|note| &note.nullifier)
}

fn read_rebuild_scan(
    conn: &rusqlite::Connection,
    id: SubwalletId,
) -> Result<Option<(u64, [u8; 32])>, FileShieldedStoreError> {
    conn.query_row(
        "SELECT end_index, digest FROM shielded_scan_coverage
         WHERE wallet_id = ?1 AND account_index = ?2 AND typeof(end_index) = 'integer'
         AND end_index BETWEEN 0 AND ?3 AND typeof(digest) = 'blob' AND length(digest) = 32",
        rusqlite::params![id.wallet_id, id.account_index, u32::MAX],
        |row| Ok((u64::from(row.get::<_, u32>(0)?), row.get(1)?)),
    )
    .optional()
    .map_err(|e| FileShieldedStoreError::Storage(format!("read scan coverage: {e}")))
}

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

    fn load_spends(&mut self, conn: &rusqlite::Connection) -> rusqlite::Result<()> {
        let mut stmt = conn
            .prepare("SELECT wallet_id, account_index, nullifier FROM shielded_spent_nullifiers")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let id = SubwalletId::new(row.get(0)?, row.get(1)?);
            let state = self.map.entry(id).or_default();
            state.recorded_spends.insert(row.get(2)?);
        }
        Ok(())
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
    /// A reset invalidated host cursors until their ledgers can be checked.
    tree_was_reset: bool,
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
    ) -> WalletResult<T> {
        let mut conn = self.pending_conn.lock().map_err(|e| {
            PlatformWalletError::ShieldedStoreError(format!("pending_conn mutex: {e}"))
        })?;
        f(&mut conn)
    }
}

impl FileBackedShieldedStore {
    fn lock_recovery(
        connection: &Mutex<rusqlite::Connection>,
    ) -> Result<MutexGuard<'_, rusqlite::Connection>, FileShieldedStoreError> {
        connection.lock().map_err(|error| {
            FileShieldedStoreError::Storage(format!("pending_conn mutex: {error}"))
        })
    }

    fn lock_tree(
        &self,
    ) -> Result<MutexGuard<'_, ClientPersistentCommitmentTree>, FileShieldedStoreError> {
        self.tree.lock().map_err(|error| {
            FileShieldedStoreError::Storage(format!("tree mutex poisoned: {error}"))
        })
    }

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
            let mut conn = Self::lock_recovery(&self.pending_conn)?;
            let tx = conn
                .transaction()
                .map_err(|e| FileShieldedStoreError::Storage(format!("begin redrive: {e}")))?;
            let nullifier_blob: Vec<u8> = redrive.nullifiers.iter().flatten().copied().collect();
            let spend_context = match redrive.spend_context {
                Some(context) => Some(context.to_bytes().ok_or_else(|| {
                    FileShieldedStoreError::Storage(
                        "the spend's protocol context has no stored form".to_string(),
                    )
                })?),
                None => None,
            };
            tx.execute(
                "INSERT OR REPLACE INTO shielded_pending_spends \
                 (wallet_id, account_index, activity_id, anchor, nullifiers, st_bytes, attempts, identity_nonce_finalized, identity_user_abandoned, private_contact_payment, anchor_height, spend_context) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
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
        let conn = Self::lock_recovery(&self.pending_conn)?;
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
        let conn = Self::lock_recovery(&self.pending_conn)?;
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
        let conn = Self::lock_recovery(&self.pending_conn)?;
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

    pub(super) fn has_recorded_spend(&self, id: SubwalletId, nullifier: &[u8; 32]) -> bool {
        self.subwallets
            .get(&id)
            .is_some_and(|s| s.recorded_spends.contains(nullifier))
    }

    /// Return the completed cursor whose receipt digest matches the host snapshot.
    pub(super) fn verified_restore_index(
        &self,
        id: SubwalletId,
        fvk: &[u8; 96],
        snapshot: &ShieldedSubwalletStartState,
    ) -> Result<Option<u64>, FileShieldedStoreError> {
        if !self.tree_was_reset {
            return Ok(Some(snapshot.last_synced_index));
        }
        let conn = self
            .pending_conn
            .lock()
            .map_err(|e| FileShieldedStoreError::Storage(format!("scan coverage mutex: {e}")))?;
        let Some((index, digest)) = read_rebuild_scan(&conn, id)? else {
            return Ok(None);
        };
        if index > snapshot.last_synced_index {
            return Ok(None);
        }
        let host_digest = scan_ledger_digest(fvk, index, &snapshot.notes, &snapshot.outgoing_notes);
        Ok((digest == host_digest).then_some(index))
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

    /// Rewind all scan cursors without discarding receipts or spend guards.
    /// The tree reset invalidates coverage; retained notes count as restored.
    pub(super) fn rewind_scan_watermarks(&mut self) {
        for state in self.subwallets.values_mut() {
            state.last_synced_index = 0;
            state.last_scanned_index = None;
            state.balance_source = if state.notes.is_empty() {
                ShieldedBalanceSource::NoHistory
            } else {
                ShieldedBalanceSource::Restored
            };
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
        let pending_conn = Self::open_recovery_connection(&path)?;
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
                    PRIMARY KEY (wallet_id, account_index, activity_id)
                )",
                [],
            )
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("create pending_spends table: {e}"))
            })?;
        // The bound shares the tree's database/WAL: committing it before an
        // append prevents a restart from pairing new leaves with an old bound.
        pending_conn
            .execute(
                "CREATE TABLE IF NOT EXISTS shielded_tree_sync_height (
                id INTEGER PRIMARY KEY CHECK (id = 0),
                height INTEGER NOT NULL CHECK (height >= 0)
            )",
                [],
            )
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("create tree sync height: {e}"))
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
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS shielded_store_meta (
                    key   TEXT    NOT NULL PRIMARY KEY,
                    value INTEGER NOT NULL
                );
                DROP TABLE IF EXISTS shielded_rebuild_scan;
                CREATE TABLE IF NOT EXISTS shielded_spent_nullifiers (
                    wallet_id     BLOB    NOT NULL,
                    account_index INTEGER NOT NULL,
                    nullifier     BLOB    NOT NULL CHECK(length(nullifier) = 32),
                    PRIMARY KEY (wallet_id, account_index, nullifier)
                ) WITHOUT ROWID;
                CREATE TABLE IF NOT EXISTS shielded_scan_coverage (
                    wallet_id     BLOB    NOT NULL,
                    account_index INTEGER NOT NULL,
                    end_index     INTEGER NOT NULL,
                    digest        BLOB    NOT NULL CHECK(length(digest) = 32),
                    PRIMARY KEY (wallet_id, account_index)
                );",
            )
            .map_err(|e| FileShieldedStoreError::Storage(format!("create store meta: {e}")))?;
        let tree_was_reset = pending_conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM shielded_store_meta WHERE key = 'tree_scan_reset')",
                [],
                |row| row.get(0),
            )
            .map_err(|e| FileShieldedStoreError::Storage(format!("read tree reset marker: {e}")))?;
        super::token_pool::create_tables(&pending_conn).map_err(|e| {
            FileShieldedStoreError::Storage(format!("create token pool tables: {e}"))
        })?;
        tip_recipients::create_table(&pending_conn).map_err(|e| {
            FileShieldedStoreError::Storage(format!("create tip recipients table: {e}"))
        })?;
        let mut subwallets = SignalledSubwallets::new();
        if tree_was_reset {
            subwallets.load_spends(&pending_conn).map_err(|e| {
                FileShieldedStoreError::Storage(format!("load recorded spends: {e}"))
            })?;
        }
        let mut store = Self {
            tree: Mutex::new(tree),
            path,
            max_checkpoints,
            tree_was_reset,
            subwallets,
            pending_conn: Mutex::new(pending_conn),
            private_contact_payments: BTreeMap::new(),
            unloaded_private_contact_payments: BTreeSet::new(),
            unloaded_note_spends: BTreeSet::new(),
            private_payment_journal: BTreeMap::new(),
            private_payment_journals: BTreeSet::new(),
            unreadable_private_payment_journal: BTreeSet::new(),
            legacy_anchor_tree_bound: None,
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
        let conn = Self::lock_recovery(&self.pending_conn)?;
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

    fn rehydrate_pending_spends(&mut self) -> Result<(), FileShieldedStoreError> {
        let conn = self.pending_conn.lock().expect("pending_conn mutex");
        let mut stmt = conn
            .prepare(
                "SELECT wallet_id, account_index, activity_id, anchor, nullifiers, st_bytes, \
                 attempts, identity_nonce_finalized, identity_user_abandoned, \
                 private_contact_payment, anchor_height, spend_context FROM shielded_pending_spends",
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
            let sw = self.subwallets.entry(id).or_default();
            for n in &redrive.nullifiers {
                sw.mark_pending(n);
                sw.set_pending_spend(
                    n,
                    redrive.anchor,
                    redrive.activity_id,
                    redrive.anchor_height,
                );
            }
            sw.arm_redrive(redrive);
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
        let conn = rusqlite::Connection::open(path)
            .map_err(|e| FileShieldedStoreError::Storage(format!("open sqlite: {e}")))?;
        for (k, v) in [
            ("journal_mode", "WAL"),
            ("synchronous", "NORMAL"),
            ("temp_store", "MEMORY"),
        ] {
            conn.pragma_update(None, k, v)
                .map_err(|e| FileShieldedStoreError::Storage(format!("PRAGMA {k}={v}: {e}")))?;
        }
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(|e| FileShieldedStoreError::Storage(format!("busy_timeout: {e}")))?;
        Ok(conn)
    }

    fn delete_redrive_row(
        &self,
        id: SubwalletId,
        activity_id: &[u8; 32],
    ) -> Result<(), FileShieldedStoreError> {
        let conn = self.pending_conn.lock().expect("pending_conn mutex");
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
        let conn = self.pending_conn.lock().expect("pending_conn mutex");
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
        let conn = Self::lock_recovery(&self.pending_conn)?;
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
            let mut conn = Self::lock_recovery(&self.pending_conn)?;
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
            let conn = Self::lock_recovery(&self.pending_conn)?;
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
            let mut conn = Self::lock_recovery(&self.pending_conn)?;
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
            let mut conn = Self::lock_recovery(&self.pending_conn)?;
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
            let conn = Self::lock_recovery(&self.pending_conn)?;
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
            let conn = self.pending_conn.lock().expect("pending_conn mutex");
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
        let mut tree = self.lock_tree()?;
        tree.append(*cmx, retention)
            .map_err(|e| FileShieldedStoreError::Storage(format!("append commitment: {e}")))
    }

    fn checkpoint_tree(&mut self, checkpoint_id: u32) -> Result<(), Self::Error> {
        let mut tree = self.lock_tree()?;
        tree.checkpoint(checkpoint_id)
            .map(|_| ())
            .map_err(|e| FileShieldedStoreError::Storage(format!("checkpoint tree: {e}")))
    }

    fn tree_anchor(&self) -> Result<[u8; 32], Self::Error> {
        let tree = self.lock_tree()?;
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

        let tree = self.lock_tree()?;
        tree.witness(Position::from(position), depth).map_err(|e| {
            FileShieldedStoreError::Storage(format!("witness({position}, depth {depth}): {e}"))
        })
    }

    fn tree_size(&self) -> Result<u64, Self::Error> {
        let tree = self.lock_tree()?;
        let size = tree
            .max_leaf_position()
            .map_err(|e| FileShieldedStoreError::Storage(format!("read tree size: {e}")))?
            .map(|p| u64::from(p) + 1)
            .unwrap_or(0);
        Ok(size)
    }

    fn tree_sync_height(&self) -> Result<Option<u64>, Self::Error> {
        let conn = self
            .pending_conn
            .lock()
            .map_err(|e| FileShieldedStoreError::Storage(format!("tree sync height mutex: {e}")))?;
        let height: Option<i64> = conn
            .query_row(
                "SELECT MAX(height) FROM shielded_tree_sync_height",
                [],
                |row| row.get(0),
            )
            .map_err(|e| FileShieldedStoreError::Storage(format!("read tree sync height: {e}")))?;
        height
            .map(u64::try_from)
            .transpose()
            .map_err(|e| FileShieldedStoreError::Storage(format!("invalid tree sync height: {e}")))
    }

    fn set_tree_sync_height(&mut self, height: u64) -> Result<(), Self::Error> {
        let height = i64::try_from(height).map_err(|e| {
            FileShieldedStoreError::Storage(format!(
                "tree sync height exceeds SQLite integer range: {e}"
            ))
        })?;
        let conn = self
            .pending_conn
            .lock()
            .map_err(|e| FileShieldedStoreError::Storage(format!("tree sync height mutex: {e}")))?;
        conn.execute(
            "INSERT INTO shielded_tree_sync_height (id, height) VALUES (0, ?1)
             ON CONFLICT(id) DO UPDATE SET height = MAX(height, excluded.height)",
            [height],
        )
        .map_err(|e| FileShieldedStoreError::Storage(format!("write tree sync height: {e}")))?;
        Ok(())
    }

    fn last_synced_note_index(&self, id: SubwalletId) -> Result<u64, Self::Error> {
        Ok(self
            .subwallets
            .get(&id)
            .map(|sw| sw.last_synced_index)
            .unwrap_or(0))
    }

    fn record_rebuild_scan(
        &mut self,
        id: SubwalletId,
        index: u64,
        fvk: &[u8; 96],
    ) -> Result<(), Self::Error> {
        if !self.tree_was_reset {
            return Ok(());
        }
        let Some(state) = self.subwallets.get_mut(&id) else {
            return Ok(());
        };
        let digest = scan_ledger_digest(fvk, index, &state.notes, &state.outgoing_notes);
        let index = u32::try_from(index).map_err(|e| {
            FileShieldedStoreError::Storage(format!("scan coverage exceeds checkpoint range: {e}"))
        })?;
        let mut conn = self
            .pending_conn
            .lock()
            .map_err(|e| FileShieldedStoreError::Storage(format!("scan coverage mutex: {e}")))?;
        let spent: Vec<_> = spent_nullifiers_below(&state.notes, u64::from(index))
            .filter(|nf| !state.recorded_spends.contains(*nf))
            .copied()
            .collect();
        let sql_error = |e| FileShieldedStoreError::Storage(format!("write scan coverage: {e}"));
        let tx = conn.transaction().map_err(sql_error)?;
        {
            let sql = "INSERT OR IGNORE INTO shielded_spent_nullifiers VALUES (?1, ?2, ?3)";
            let mut insert = tx.prepare_cached(sql).map_err(sql_error)?;
            for nf in &spent {
                insert
                    .execute(rusqlite::params![id.wallet_id, id.account_index, nf])
                    .map_err(sql_error)?;
            }
        }
        tx.execute(
            "INSERT OR REPLACE INTO shielded_scan_coverage VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![id.wallet_id, id.account_index, index, digest],
        )
        .map_err(sql_error)?;
        tx.commit().map_err(sql_error)?;
        state.recorded_spends.extend(spent);
        Ok(())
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
        {
            let mut conn = self.pending_conn.lock().expect("pending_conn mutex");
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
            tx.execute(
                "DELETE FROM shielded_spent_nullifiers WHERE wallet_id = ?1",
                [wallet_id.as_slice()],
            )
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("purge wallet spend evidence: {e}"))
            })?;
            tx.execute(
                "DELETE FROM shielded_scan_coverage WHERE wallet_id = ?1",
                [wallet_id.as_slice()],
            )
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("purge wallet scan coverage: {e}"))
            })?;
            tip_recipients::purge_wallet(&tx, wallet_id).map_err(|e| {
                FileShieldedStoreError::Storage(format!("purge tip recipients for wallet: {e}"))
            })?;
            super::token_pool::purge_wallet(&tx, wallet_id).map_err(|e| {
                FileShieldedStoreError::Storage(format!("purge token pools for wallet: {e}"))
            })?;
            super::pending_batches::purge_wallet(&tx, wallet_id).map_err(|e| {
                FileShieldedStoreError::Storage(format!("purge pending batches for wallet: {e}"))
            })?;
            tx.commit().map_err(|e| {
                FileShieldedStoreError::Storage(format!("commit wallet purge: {e}"))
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
            let mut conn = self.pending_conn.lock().expect("pending_conn mutex");
            let tx = conn.transaction().map_err(|e| {
                FileShieldedStoreError::Storage(format!("begin account purge: {e}"))
            })?;
            tx.execute(
                "DELETE FROM shielded_pending_spends \
                 WHERE wallet_id = ?1 AND account_index = ?2 \
                   AND length(nullifiers) > 0",
                rusqlite::params![id.wallet_id.as_slice(), id.account_index],
            )
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("purge pending spends for subwallet: {e}"))
            })?;
            tx.execute(
                "DELETE FROM shielded_spent_nullifiers WHERE wallet_id = ?1 AND account_index = ?2",
                rusqlite::params![id.wallet_id.as_slice(), id.account_index],
            )
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("purge account spend evidence: {e}"))
            })?;
            tx.execute(
                "DELETE FROM shielded_scan_coverage WHERE wallet_id = ?1 AND account_index = ?2",
                rusqlite::params![id.wallet_id.as_slice(), id.account_index],
            )
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("purge account scan coverage: {e}"))
            })?;
            super::token_pool::purge_subwallet(&tx, id).map_err(|e| {
                FileShieldedStoreError::Storage(format!("purge token pools for subwallet: {e}"))
            })?;
            tx.commit().map_err(|e| {
                FileShieldedStoreError::Storage(format!("commit account purge: {e}"))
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
            let mut conn = self.pending_conn.lock().expect("pending_conn mutex");
            let tx = conn
                .transaction()
                .map_err(|e| FileShieldedStoreError::Storage(format!("begin full purge: {e}")))?;
            tx.execute_batch(
                "DELETE FROM shielded_pending_spends; DELETE FROM shielded_scan_coverage;
                 DELETE FROM shielded_spent_nullifiers;",
            )
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("purge all spend records: {e}"))
            })?;
            super::token_pool::purge_all(&tx).map_err(|e| {
                FileShieldedStoreError::Storage(format!("purge all token pools: {e}"))
            })?;
            tx.commit()
                .map_err(|e| FileShieldedStoreError::Storage(format!("commit full purge: {e}")))?;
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

    fn reset_commitment_tree(&mut self) -> Result<(), Self::Error> {
        let size = self.tree_size()?;
        self.raise_largest_tree_size(size)?;
        // The `ClientPersistentCommitmentTree` wrapper owns its
        // `Connection` and exposes no public truncate (only the inner
        // `SqliteShardStore` has `truncate_shards`). A full reset
        // therefore wipes the tree tables on a fresh connection and
        // rebuilds the wrapper over the now empty DB, so the in-memory
        // shardtree frontier/cap reflect the empty state. Reopening —
        // rather than mutating the live tree — is what guarantees
        // `tree_size()` reads back 0: the wrapper caches frontier nodes
        // that a bare `DELETE` wouldn't clear.
        //
        // The reset is atomic: the deletes and the replacement wrapper are
        // staged in ONE transaction and the live wrapper is swapped only
        // after it commits. Any failure before that rolls back, leaving the
        // disk and the live tree exactly as they were — a half-emptied tree
        // under a stale frontier would let the next sync append onto
        // leaves the disk no longer holds. The replacement opens on the
        // staging connection (shared mode) so it reads the uncommitted
        // empty state; this function drops its own handle before
        // returning, so the wrapper is that connection's only user.
        // Borrows only the `tree` field: `tree_was_reset` is set while the guard is held.
        let mut tree = self
            .tree
            .lock()
            .map_err(|e| FileShieldedStoreError::Storage(format!("tree mutex poisoned: {e}")))?;
        let conn = Arc::new(Mutex::new(Self::open_tuned_connection(&self.path)?));
        // Locks only per statement: the wrapper takes the same mutex.
        let run = |sql: &str, what: &str| -> Result<(), FileShieldedStoreError> {
            conn.lock()
                .map_err(|e| {
                    FileShieldedStoreError::Storage(format!("reset connection poisoned: {e}"))
                })?
                .execute_batch(sql)
                .map_err(|e| FileShieldedStoreError::Storage(format!("{what}: {e}")))
        };

        run("BEGIN IMMEDIATE;", "begin commitment tree reset")?;
        let staged = run(
            "DELETE FROM commitment_tree_checkpoint_marks_removed;
             DELETE FROM commitment_tree_checkpoints;
             DELETE FROM commitment_tree_shards;
             DELETE FROM commitment_tree_cap;
             DELETE FROM shielded_tree_sync_height;
             DELETE FROM shielded_scan_coverage;
             INSERT OR IGNORE INTO shielded_store_meta (key, value) VALUES ('tree_scan_reset', 1);",
            "reset commitment tree tables",
        )
        .and_then(|()| {
            ClientPersistentCommitmentTree::open_on_shared_connection(
                Arc::clone(&conn),
                self.max_checkpoints,
            )
            .map_err(|e| FileShieldedStoreError::Storage(format!("reopen commitment tree: {e}")))
        })
        .and_then(|replacement| {
            run("COMMIT;", "commit commitment tree reset")?;
            Ok(replacement)
        });
        let replacement = match staged {
            Ok(replacement) => replacement,
            Err(e) => {
                // A failed COMMIT may already have rolled back on its own.
                if let Err(rollback) = run("ROLLBACK;", "roll back commitment tree reset") {
                    tracing::debug!(error = %rollback, "commitment tree reset rollback");
                }
                return Err(e);
            }
        };
        *tree = replacement;
        self.tree_was_reset = true;

        // Durably flush the DELETEs into the main database file with a
        // TRUNCATE checkpoint. This runs after COMMIT, outside the atomic
        // reset: a failed or busy checkpoint leaves the reset committed and
        // the live tree consistent with it, so the caller sees an error for a
        // reset that took effect. Only durability against a power loss or OS
        // crash is at stake, and a retry just resets again.
        //
        // The store runs `synchronous=NORMAL` in WAL mode (see
        // `open_tuned_connection`), so a committed transaction lands in the
        // `-wal` file but is NOT fsync'd until a checkpoint. Other connections
        // (`pending_conn`) stay open on the same file, so SQLite's
        // last-connection-close auto-checkpoint never fires — the emptied
        // tables live only in the WAL. A process kill keeps those frames,
        // because the OS still holds them and the next open recovers them; a
        // power loss or OS crash can lose them and bring back the OLD full
        // tree. A completed TRUNCATE checkpoint rewrites and syncs the main db
        // and resets the WAL, closing that window. SQLite reports one blocked
        // by another connection as a `busy=1` row, not as an error, so that
        // row must be read; `execute_batch` would discard it.
        //
        // This checkpoint was added for a "Clear did nothing" report (tree
        // frozen at 771/771 after a Clear and an Android force-stop). A kill
        // alone does not lose committed frames, so that report's cause is not
        // established here.
        let busy: i64 = conn
            .lock()
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("reset connection poisoned: {e}"))
            })?
            .query_row("PRAGMA wal_checkpoint(TRUNCATE);", [], |row| row.get(0))
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("checkpoint after tree reset: {e}"))
            })?;
        if busy != 0 {
            return Err(FileShieldedStoreError::Storage(
                "checkpoint after tree reset was busy: the reset is committed but may not \
                 survive a power loss or OS crash; retry to reset again"
                    .to_string(),
            ));
        }
        Ok(())
    }
}

/// The batches a wallet signed are kept in the shielded store's database, next to the token
/// pool deposits a batch item records, in one transaction with them. Every call holds the
/// store's read lock only while it touches the database.
#[async_trait::async_trait]
impl PendingBatchStore for tokio::sync::RwLock<FileBackedShieldedStore> {
    fn is_durable(&self) -> bool {
        true
    }

    fn supports_pool_deposits(&self) -> bool {
        true
    }

    async fn unresolved_batches(&self) -> Result<Vec<PendingBatch>, PlatformWalletError> {
        let store = self.read().await;
        let conn = store.pending_conn.lock().map_err(|e| {
            PlatformWalletError::ShieldedStoreError(format!("pending_conn mutex: {e}"))
        })?;
        super::pending_batches::load_all(&conn)
    }

    async fn store_pending_batch(&self, batch: &PendingBatch) -> Result<(), PlatformWalletError> {
        let store = self.read().await;
        let mut conn = store.pending_conn.lock().map_err(|e| {
            PlatformWalletError::ShieldedStoreError(format!("pending_conn mutex: {e}"))
        })?;
        super::pending_batches::store(&mut conn, batch)
    }

    async fn pending_batches(
        &self,
        wallet_id: WalletId,
        identity_id: Identifier,
    ) -> Result<Vec<PendingBatch>, PlatformWalletError> {
        let store = self.read().await;
        let conn = store.pending_conn.lock().map_err(|e| {
            PlatformWalletError::ShieldedStoreError(format!("pending_conn mutex: {e}"))
        })?;
        super::pending_batches::load(&conn, wallet_id, identity_id)
    }

    async fn store_signed_batch(
        &self,
        batch: &PendingBatch,
        transitions: &[&StateTransition],
    ) -> Result<(), PlatformWalletError> {
        let store = self.read().await;
        let mut conn = store.pending_conn.lock().map_err(|e| {
            PlatformWalletError::ShieldedStoreError(format!("pending_conn mutex: {e}"))
        })?;
        super::pending_batches::store_signed(&mut conn, batch, transitions)
    }
}

#[cfg(test)]
mod tests;
