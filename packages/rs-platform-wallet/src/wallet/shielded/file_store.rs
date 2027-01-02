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

use dash_sdk::platform::dashpay::PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME;
use dpp::data_contracts::SystemDataContract;
use dpp::serialization::{PlatformDeserializableTrusted, PlatformSerializable};
use dpp::state_transition::private_document_create_from_shielded_pool_transition::accessors::PrivateDocumentCreateFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::split_form::StateTransitionInForm;
use dpp::state_transition::StateTransition;
use grovedb_commitment_tree::{ClientPersistentCommitmentTree, Position, Retention};
use rusqlite::OptionalExtension;
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use super::balance::{ShieldedBalanceSource, ShieldedLocalAccountBalance};
use super::operations::pays_for_key_exchange;
use super::shown_contact_codes;
use super::store::{
    ContactRequestPair, PaidContactRequest, PendingRedrive, PrivateContactPayment,
    PrivatePaymentEntry, PrivatePaymentRecord, ShieldedNote, ShieldedOutgoingNote, ShieldedStore,
    SpendContext, StalePendingSpend, SubwalletId, SubwalletState, TipStage, RELEASED_ATTEMPTS,
};
use super::tip_recipients::{self, ConfirmedTipRecipient};
use super::untold_rotations;
use crate::error::PlatformWalletError;
use crate::util::now_ms;
use crate::wallet::identity::network::{PendingBatch, PendingBatchStore};
use crate::wallet::platform_wallet::WalletId;
use dpp::prelude::Identifier;
use platform_encryption::AUTO_ACCEPT_LEN;

const PRIVATE_DOCUMENT_CREATE_KIND: &str = "private document create from shielded pool";
const SHIELDED_TRANSFER_KIND: &str = "shielded transfer";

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
    paid_contact_requests: BTreeMap<(SubwalletId, [u8; 32]), SavedContactRequest>,
    unloaded_private_contact_payments: BTreeSet<Option<WalletId>>,
    unloaded_key_exchange_requests: BTreeSet<Option<WalletId>>,
    unloaded_note_spends: BTreeSet<Option<WalletId>>,
    /// The signed bytes of each of [`Self::unloaded_note_spends`]' rows that is a shielded
    /// transfer, with its wallet when that reads: they hold their wallet (`transfer_hold`).
    damaged_transfers: Vec<(Option<WalletId>, Vec<u8>)>,
    private_payment_journal: BTreeMap<(WalletId, [u8; 32]), PrivatePaymentRecord>,
    private_payment_journals: BTreeSet<WalletId>,
    unreadable_private_payment_journal: BTreeSet<Option<WalletId>>,
    legacy_anchor_tree_bound: Option<u64>,
    _owner_lock: Option<File>,
}

/// The contact request a saved record says it pays for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SavedContactRequest {
    /// The association, as it was saved.
    Readable(PaidContactRequest),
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

/// A tip recipient row read back at its widths, or `corrupted` when it does
/// not read: an absent row is reported only when there is none.
fn tip_recipient_from_row(
    row: Option<(Vec<u8>, Vec<u8>)>,
    corrupted: &str,
) -> Result<Option<ConfirmedTipRecipient>, FileShieldedStoreError> {
    row.map(|(identity_id, address)| tip_recipient_from_columns(&identity_id, &address, corrupted))
        .transpose()
}

/// A tip recipient's columns read back at their widths, or `corrupted`.
fn tip_recipient_from_columns(
    identity_id: &[u8],
    address: &[u8],
    corrupted: &str,
) -> Result<ConfirmedTipRecipient, FileShieldedStoreError> {
    match (
        <[u8; 32]>::try_from(identity_id),
        <[u8; 43]>::try_from(address),
    ) {
        (Ok(identity_id), Ok(address)) => Ok((identity_id, address)),
        _ => Err(FileShieldedStoreError::RecoveryCorrupted {
            account_index: None,
            reason: corrupted.to_owned(),
        }),
    }
}

/// Raises the number kept under `key` to `value`, unless it is higher already.
fn raise_meta(
    conn: &rusqlite::Connection,
    key: &str,
    value: u64,
) -> Result<(), FileShieldedStoreError> {
    let value = i64::try_from(value).map_err(|_| {
        FileShieldedStoreError::Storage(format!("{key} {value} past SQLite's integers"))
    })?;
    conn.execute(
        "INSERT INTO shielded_store_meta (key, value) VALUES (?1, ?2) \
         ON CONFLICT(key) DO UPDATE SET value = MAX(value, excluded.value)",
        rusqlite::params![key, value],
    )
    .map(|_| ())
    .map_err(|e| FileShieldedStoreError::Storage(format!("raise {key}: {e}")))
}

/// The number kept under `key`, 0 when there is none.
fn read_meta(conn: &rusqlite::Connection, key: &str) -> Result<u64, FileShieldedStoreError> {
    let value: Option<i64> = conn
        .query_row(
            "SELECT value FROM shielded_store_meta WHERE key = ?1",
            [key],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| FileShieldedStoreError::Storage(format!("read {key}: {e}")))?;
    let value = value.unwrap_or_default();
    u64::try_from(value).map_err(|_| FileShieldedStoreError::RecoveryCorrupted {
        account_index: None,
        reason: format!("a negative {key} {value}"),
    })
}

/// Where [`ShieldedStore::note_key_exchange_settled`] keeps the block of `wallet_id`.
fn key_exchange_settled_key(wallet_id: WalletId) -> String {
    format!("key_exchange_settled:{}", hex::encode(wallet_id))
}

/// Where `id`'s saved spend `activity_id` pays for a key exchange or for a request under one, keeps the
/// block of the latest scan as the one it settled in, in the transaction `tx` that drops its record: it
/// executed by then, or may have. This is for whatever drops a record without having noted the block
/// ([`ShieldedStore::note_key_exchange_settled`]). A record that does not decode counts as such a one.
fn keep_block_of_key_exchange_payment(
    tx: &rusqlite::Transaction<'_>,
    id: SubwalletId,
    activity_id: &[u8; 32],
) -> Result<(), FileShieldedStoreError> {
    let st_bytes: Option<Vec<u8>> = tx
        .query_row(
            "SELECT st_bytes FROM shielded_pending_spends \
             WHERE wallet_id = ?1 AND account_index = ?2 AND activity_id = ?3",
            rusqlite::params![
                id.wallet_id.as_slice(),
                id.account_index,
                activity_id.as_slice(),
            ],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| FileShieldedStoreError::Storage(format!("read dropped redrive: {e}")))?;
    let pays_for_one = st_bytes.is_some_and(|st_bytes| {
        StateTransition::deserialize_from_bytes_trusted(&st_bytes)
            .map_or(true, |transition| pays_for_key_exchange(&transition))
    });
    if !pays_for_one {
        return Ok(());
    }
    let scanned_to = super::token_pool::sweep_height(tx)
        .map_err(|e| FileShieldedStoreError::Storage(e.to_string()))?;
    raise_meta(tx, &key_exchange_settled_key(id.wallet_id), scanned_to)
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
        self.paid_contact_requests
            .retain(|(owner, activity_id), _| {
                *owner != id || live.is_some_and(|sw| sw.redrives.contains_key(activity_id))
            });
    }

    fn arm_redrive_paying_for(
        &mut self,
        id: SubwalletId,
        redrive: PendingRedrive,
        payment: Option<PaidContactRequest>,
        records: &[PrivatePaymentRecord],
        tip: Option<&TipStage>,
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
            // A record saved again replaces what it says and keeps when it was first saved and
            // whether it outlived its wallet's removal.
            tx.execute(
                "INSERT INTO shielded_pending_spends \
                 (wallet_id, account_index, activity_id, anchor, nullifiers, st_bytes, attempts, identity_nonce_finalized, identity_user_abandoned, private_contact_payment, anchor_height, spend_context, started_at_ms) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13) \
                 ON CONFLICT (wallet_id, account_index, activity_id) DO UPDATE SET \
                 anchor = excluded.anchor, nullifiers = excluded.nullifiers, \
                 st_bytes = excluded.st_bytes, attempts = excluded.attempts, \
                 identity_nonce_finalized = excluded.identity_nonce_finalized, \
                 identity_user_abandoned = excluded.identity_user_abandoned, \
                 private_contact_payment = excluded.private_contact_payment, \
                 anchor_height = excluded.anchor_height, spend_context = excluded.spend_context",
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
                    payment.map(PaidContactRequest::to_bytes),
                    redrive
                        .anchor_height
                        .and_then(|height| i64::try_from(height).ok()),
                    spend_context,
                    i64::try_from(now_ms()).ok(),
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
            if let Some(tip) = tip {
                tip_recipients::stage(&tx, id, &redrive.activity_id, tip).map_err(|e| {
                    FileShieldedStoreError::Storage(format!("stage tip recipient: {e}"))
                })?;
            }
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
                self.paid_contact_requests.insert(
                    (id, redrive.activity_id),
                    SavedContactRequest::Readable(payment),
                );
            }
            None => {
                self.paid_contact_requests
                    .remove(&(id, redrive.activity_id));
            }
        }
        self.subwallets.entry(id).or_default().arm_redrive(redrive);
        Ok(())
    }

    /// Fails where a saved payment of `wallet_id`, one of `unloaded`, did not load.
    fn refuse_unloaded_contact_requests(
        unloaded: &BTreeSet<Option<WalletId>>,
        wallet_id: WalletId,
    ) -> Result<(), FileShieldedStoreError> {
        if unloaded.contains(&Some(wallet_id)) || unloaded.contains(&None) {
            return Err(FileShieldedStoreError::RecoveryCorrupted {
                account_index: None,
                reason: "a damaged saved payment of the wallet carries a private contact request \
                         association"
                    .to_string(),
            });
        }
        Ok(())
    }

    fn unreadable_contact_request(id: SubwalletId) -> FileShieldedStoreError {
        FileShieldedStoreError::RecoveryCorrupted {
            account_index: Some(id.account_index),
            reason: "the private contact request a saved payment pays for does not decode"
                .to_string(),
        }
    }

    /// Whether the transition of a saved spend appends to DashPay's `privateContactRequestV2` type.
    /// `None` when it does not decode.
    fn appends_key_exchange_request(st_bytes: &[u8]) -> Option<bool> {
        let transition = StateTransition::deserialize_from_bytes_trusted(st_bytes).ok()?;
        Some(match transition {
            StateTransition::PrivateDocumentCreateFromShieldedPool(transition) => {
                transition.targets().iter().any(|target| {
                    target.data_contract_id == SystemDataContract::Dashpay.id()
                        && target.document_type_name
                            == PRIVATE_CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME
                })
            }
            _ => false,
        })
    }

    /// Keeps the rotation of `account_reference` from and to `pair` as one no call has given to its
    /// caller ([`untold_rotations`]).
    pub(crate) fn note_untold_rotation(
        &self,
        wallet_id: WalletId,
        pair: &ContactRequestPair,
        account_reference: u32,
    ) -> Result<(), FileShieldedStoreError> {
        let conn = Self::lock_recovery(&self.pending_conn)?;
        untold_rotations::note(&conn, wallet_id, pair, account_reference)
            .map_err(|e| FileShieldedStoreError::Storage(format!("note an untold rotation: {e}")))
    }

    /// Drops what [`Self::note_untold_rotation`] kept of the rotation of `account_reference`.
    pub(crate) fn note_rotation_told(
        &self,
        wallet_id: WalletId,
        pair: &ContactRequestPair,
        account_reference: u32,
    ) -> Result<(), FileShieldedStoreError> {
        let conn = Self::lock_recovery(&self.pending_conn)?;
        untold_rotations::told(&conn, wallet_id, pair, account_reference)
            .map_err(|e| FileShieldedStoreError::Storage(format!("drop an untold rotation: {e}")))
    }

    /// Whether [`Self::note_untold_rotation`] keeps the rotation of `account_reference`.
    pub(crate) fn is_rotation_untold(
        &self,
        wallet_id: WalletId,
        pair: &ContactRequestPair,
        account_reference: u32,
    ) -> Result<bool, FileShieldedStoreError> {
        let conn = Self::lock_recovery(&self.pending_conn)?;
        untold_rotations::is_untold(&conn, wallet_id, pair, account_reference)
            .map_err(|e| FileShieldedStoreError::Storage(format!("read untold rotations: {e}")))
    }

    /// Records that `owner` shows the contact code of the bytes `code`, valid until `expiry`
    /// ([`shown_contact_codes`]).
    pub(crate) fn record_shown_contact_code(
        &self,
        wallet_id: WalletId,
        owner: &[u8; 32],
        expiry: u32,
        code: &[u8; AUTO_ACCEPT_LEN],
        now_secs: u64,
    ) -> Result<(), FileShieldedStoreError> {
        let conn = Self::lock_recovery(&self.pending_conn)?;
        shown_contact_codes::record(&conn, wallet_id, owner, expiry, code, now_secs)
            .map_err(|e| FileShieldedStoreError::Storage(format!("record a shown code: {e}")))
    }

    /// The code of `owner` valid until `expiry`, where [`Self::record_shown_contact_code`] keeps it.
    pub(crate) fn shown_contact_code(
        &self,
        wallet_id: WalletId,
        owner: &[u8; 32],
        expiry: u32,
    ) -> Result<Option<[u8; AUTO_ACCEPT_LEN]>, FileShieldedStoreError> {
        let conn = Self::lock_recovery(&self.pending_conn)?;
        shown_contact_codes::get(&conn, wallet_id, owner, expiry)
            .map_err(|e| FileShieldedStoreError::Storage(format!("read shown codes: {e}")))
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

    /// The recipient `payer` last confirmed for the normalized DPNS `label`
    /// from `wallet_id`: the one whose transfer executed. `None` when there is
    /// none. Fails for a row that does not read back.
    pub(crate) fn confirmed_tip_recipient(
        &self,
        wallet_id: WalletId,
        payer: &[u8],
        label: &str,
    ) -> Result<Option<ConfirmedTipRecipient>, FileShieldedStoreError> {
        let conn = Self::lock_recovery(&self.pending_conn)?;
        let row = tip_recipients::confirmed(&conn, wallet_id, payer, label)
            .map_err(|e| FileShieldedStoreError::Storage(format!("read tip recipient: {e}")))?;
        tip_recipient_from_row(row, "a confirmed tip recipient does not read back")
    }

    /// The file this store keeps its state in, for tests that reach under it.
    #[cfg(test)]
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Every recipient `payer` staged for the normalized DPNS `label` from
    /// `wallet_id` and that is not decided yet, oldest first, each with whether
    /// the saved record of the transfer that pays it is still on file: `true`,
    /// the transfer may still execute; `false`, its record is gone without its
    /// outcome being decided (its notes seen spent before its own transition
    /// was read), so it may have been paid. A resync keeps the rows;
    /// [`ShieldedStore::purge_wallet`] drops them.
    ///
    /// Fails for a row that does not read back, rather than reporting it
    /// absent: a payment it stands for would then go unreported.
    pub(crate) fn staged_tip_recipients(
        &self,
        wallet_id: WalletId,
        payer: &[u8],
        label: &str,
    ) -> Result<Vec<(ConfirmedTipRecipient, bool)>, FileShieldedStoreError> {
        let conn = Self::lock_recovery(&self.pending_conn)?;
        let rows = tip_recipients::staged(&conn, wallet_id, payer, label).map_err(|e| {
            FileShieldedStoreError::Storage(format!("read staged tip recipient: {e}"))
        })?;
        rows.into_iter()
            .map(|row| {
                let recipient = tip_recipient_from_columns(
                    &row.identity_id,
                    &row.address,
                    "a staged tip recipient does not read back",
                )?;
                Ok((recipient, row.record_on_file))
            })
            .collect()
    }

    /// The spends of `wallet_id` whose staged tip recipient is undecided with no
    /// saved record left ([`Self::staged_tip_recipients`]). One whose own
    /// outputs are seen on chain executed: [`ShieldedStore::clear_redrive`]
    /// confirms its tip without the record. A row whose activity id does not
    /// read back names no spend and stays undecided.
    pub(crate) fn undecided_tip_spends(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<(SubwalletId, [u8; 32])>, FileShieldedStoreError> {
        let conn = Self::lock_recovery(&self.pending_conn)?;
        let spends = tip_recipients::undecided(&conn, wallet_id)
            .map_err(|e| FileShieldedStoreError::Storage(format!("read undecided tips: {e}")))?;
        Ok(spends
            .into_iter()
            .filter_map(|(account, activity_id)| {
                let Ok(activity_id) = <[u8; 32]>::try_from(activity_id.as_slice()) else {
                    tracing::warn!(
                        account,
                        "a staged tip's activity id does not read back; the tip stays undecided"
                    );
                    return None;
                };
                Some((SubwalletId::new(wallet_id, account), activity_id))
            })
            .collect())
    }

    /// Keep `recipient` as the one `payer` confirmed for the normalized DPNS
    /// `label` from `wallet_id`, replacing an earlier one
    /// ([`Self::confirmed_tip_recipient`]), and drop the name's staged
    /// recipients, in one transaction: a tip to it executed. Durable once this
    /// returns.
    pub(crate) fn confirm_tip_recipient(
        &mut self,
        wallet_id: WalletId,
        payer: &[u8],
        label: &str,
        recipient: &ConfirmedTipRecipient,
    ) -> Result<(), FileShieldedStoreError> {
        let mut conn = Self::lock_recovery(&self.pending_conn)?;
        tip_recipients::confirm(&mut conn, wallet_id, payer, label, recipient)
            .map_err(|e| FileShieldedStoreError::Storage(format!("save tip recipient: {e}")))
    }

    /// Whether a damaged note-spend recovery row of `wallet_id`, or of a wallet that does not read,
    /// was retained without being loaded: a spend it records may still land, but nothing here holds
    /// its activity id, so what it holds must not be judged orphaned.
    pub(crate) fn has_unloaded_note_spends(&self, wallet_id: WalletId) -> bool {
        self.unloaded_note_spends.contains(&Some(wallet_id))
            || self.unloaded_note_spends.contains(&None)
    }

    /// When the record of `id`'s spend `activity_id` was first saved, in milliseconds since the
    /// epoch. `None` when there is no such record, or it was saved by a build that kept no time.
    pub(crate) fn redrive_started_at_ms(
        &self,
        id: SubwalletId,
        activity_id: &[u8; 32],
    ) -> Option<u64> {
        let conn = Self::lock_recovery(&self.pending_conn).ok()?;
        conn.query_row(
            "SELECT started_at_ms FROM shielded_pending_spends \
             WHERE wallet_id = ?1 AND account_index = ?2 AND activity_id = ?3",
            rusqlite::params![
                id.wallet_id.as_slice(),
                id.account_index,
                activity_id.as_slice()
            ],
            |row| row.get::<_, Option<i64>>(0),
        )
        .optional()
        .ok()
        .flatten()
        .flatten()
        .and_then(|started| u64::try_from(started).ok())
    }

    /// Mark `id`'s record `activity_id` as released by the user, durably
    /// ([`PendingRedrive::is_released`]). Returns whether there is such a record.
    pub(crate) fn release_transfer(
        &mut self,
        id: SubwalletId,
        activity_id: &[u8; 32],
    ) -> Result<bool, FileShieldedStoreError> {
        let changed =
            Self::release_row(&*Self::lock_recovery(&self.pending_conn)?, id, activity_id)?;
        if let Some(state) = self.subwallets.get_mut(&id) {
            state.release_record(activity_id);
        }
        Ok(changed)
    }

    fn release_row(
        conn: &rusqlite::Connection,
        id: SubwalletId,
        activity_id: &[u8; 32],
    ) -> Result<bool, FileShieldedStoreError> {
        conn.execute(
            "UPDATE shielded_pending_spends SET attempts = ?4 \
             WHERE wallet_id = ?1 AND account_index = ?2 AND activity_id = ?3",
            rusqlite::params![
                id.wallet_id.as_slice(),
                id.account_index,
                activity_id.as_slice(),
                RELEASED_ATTEMPTS,
            ],
        )
        .map(|changed| changed > 0)
        .map_err(|e| FileShieldedStoreError::Storage(format!("release a transfer: {e}")))
    }

    /// The key a user's release of the damaged transfer `st_bytes` is kept under. A row whose
    /// wallet does not read holds every wallet, so each wallet releases it for itself.
    fn damaged_release_key(wallet_id: WalletId, st_bytes: &[u8]) -> String {
        format!(
            "damaged_transfer_released:{}:{}",
            hex::encode(wallet_id),
            hex::encode(Sha256::digest(st_bytes))
        )
    }

    /// The rows that hold `wallet_id` as damaged transfers and that the user has not released
    /// for it. One whose release cannot be read is among them: it holds.
    fn damaged_transfers_of(&self, wallet_id: WalletId) -> Vec<&(Option<WalletId>, Vec<u8>)> {
        self.damaged_transfers
            .iter()
            .filter(|(owner, _)| owner.is_none_or(|owner| owner == wallet_id))
            .filter(|(_, st_bytes)| {
                let released = Self::lock_recovery(&self.pending_conn).is_ok_and(|conn| {
                    conn.query_row(
                        "SELECT EXISTS(SELECT 1 FROM shielded_store_meta WHERE key = ?1)",
                        rusqlite::params![Self::damaged_release_key(wallet_id, st_bytes)],
                        |row| row.get::<_, bool>(0),
                    )
                    .unwrap_or(false)
                });
                !released
            })
            .collect()
    }

    /// The records of `wallet_id` that hold it because they do not read back, by account.
    fn unreadable_transfers(&self, wallet_id: WalletId) -> Vec<(SubwalletId, [u8; 32])> {
        self.subwallets
            .iter()
            .filter(|(id, _)| id.wallet_id == wallet_id)
            .flat_map(|(id, state)| {
                state
                    .unreadable_transfers()
                    .into_iter()
                    .map(|activity_id| (*id, activity_id))
            })
            .collect()
    }

    /// Whether a saved record of `wallet_id` that may be a shielded transfer does not read back,
    /// and the user has not released it ([`Self::release_unreadable_transfers`]).
    pub(crate) fn has_unreadable_transfers(&self, wallet_id: WalletId) -> bool {
        !self.unreadable_transfers(wallet_id).is_empty()
            || !self.damaged_transfers_of(wallet_id).is_empty()
    }

    /// Release, durably and in one write, the records that hold `wallet_id` now because they do
    /// not read back. One that stops reading back later holds it again.
    pub(crate) fn release_unreadable_transfers(
        &mut self,
        wallet_id: WalletId,
    ) -> Result<(), FileShieldedStoreError> {
        let records = self.unreadable_transfers(wallet_id);
        let damaged: Vec<String> = self
            .damaged_transfers_of(wallet_id)
            .into_iter()
            .map(|(_, st_bytes)| Self::damaged_release_key(wallet_id, st_bytes))
            .collect();
        {
            let failed = |e| FileShieldedStoreError::Storage(format!("release unreadable: {e}"));
            let mut conn = Self::lock_recovery(&self.pending_conn)?;
            let tx = conn.transaction().map_err(failed)?;
            for (id, activity_id) in &records {
                Self::release_row(&tx, *id, activity_id)?;
            }
            for key in &damaged {
                tx.execute(
                    "INSERT OR REPLACE INTO shielded_store_meta (key, value) VALUES (?1, 1)",
                    rusqlite::params![key],
                )
                .map_err(failed)?;
            }
            tx.commit().map_err(failed)?;
        }
        for (id, activity_id) in &records {
            if let Some(state) = self.subwallets.get_mut(id) {
                state.release_record(activity_id);
            }
        }
        Ok(())
    }

    /// The records that outlived the removal of their wallet ([`ShieldedStore::purge_wallet`]),
    /// by account and activity id. A record stays marked after its wallet is added again. A
    /// damaged row that names neither is left out: it holds its wallet, and nothing here can
    /// settle it.
    pub(crate) fn transfers_of_removed_wallets(
        &self,
    ) -> Result<BTreeSet<(SubwalletId, [u8; 32])>, FileShieldedStoreError> {
        let conn = Self::lock_recovery(&self.pending_conn)?;
        let mut statement = conn
            .prepare(
                "SELECT wallet_id, account_index, activity_id FROM shielded_pending_spends \
                 WHERE wallet_removed = 1",
            )
            .map_err(|e| FileShieldedStoreError::Storage(format!("prepare kept transfers: {e}")))?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, Vec<u8>>(0).ok(),
                    row.get::<_, u32>(1).ok(),
                    row.get::<_, Vec<u8>>(2).ok(),
                ))
            })
            .map_err(|e| FileShieldedStoreError::Storage(format!("query kept transfers: {e}")))?;
        let mut kept = BTreeSet::new();
        for row in rows {
            let (Some(wallet_id), Some(account_index), Some(activity_id)) = row.map_err(|e| {
                FileShieldedStoreError::Storage(format!("read a kept transfer: {e}"))
            })?
            else {
                continue;
            };
            if let (Ok(wallet_id), Ok(activity_id)) = (
                <[u8; 32]>::try_from(wallet_id.as_slice()),
                <[u8; 32]>::try_from(activity_id.as_slice()),
            ) {
                kept.insert((SubwalletId::new(wallet_id, account_index), activity_id));
            }
        }
        Ok(kept)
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
            reserved_credits: self.reserved_balance(id)?,
            last_scanned_index: state.and_then(|state| state.last_scanned_index),
            source: state.map(|state| state.balance_source).unwrap_or_default(),
        })
    }

    /// Whether the subwallet has completed a scan: a completed pass or a
    /// restored sync state left scan coverage. A restart of the scan keeps
    /// this evidence, even for a scan of an empty pool that left the
    /// watermark at 0.
    pub(super) fn has_completed_a_scan(&self, id: SubwalletId) -> bool {
        self.subwallets
            .get(&id)
            .is_some_and(|state| state.completed_a_scan || state.last_synced_index > 0)
    }

    pub(super) fn restore_balance_metadata(
        &mut self,
        id: SubwalletId,
        index: u64,
        has_sync_state: bool,
        has_notes: bool,
    ) -> Result<(), FileShieldedStoreError> {
        let tree_size = self.tree_size()?;
        let state = self.subwallets.entry(id).or_default();
        state.last_synced_index = state.last_synced_index.max(index.min(tree_size));
        if has_sync_state || index > 0 {
            state.last_scanned_index = Some(state.last_scanned_index.unwrap_or(0).max(index));
            state.completed_a_scan = true;
        }
        if state.balance_source == ShieldedBalanceSource::NoHistory
            && (has_notes || has_sync_state || index > 0)
        {
            state.balance_source = ShieldedBalanceSource::Restored;
        }
        Ok(())
    }

    /// Whether the commitment tree holds any of `cmxs`: whether a scan has read one of these outputs
    /// on chain. The tree is this store's own file and keeps every commitment a scan read (each is
    /// appended marked, so none is pruned), so the answer does not rest on what a host kept. Reads
    /// the whole tree.
    pub(super) fn tree_holds_any(&self, cmxs: &[[u8; 32]]) -> Result<bool, FileShieldedStoreError> {
        let unread = |e| FileShieldedStoreError::Storage(format!("search commitment tree: {e}"));
        let conn = Self::lock_recovery(&self.pending_conn)?;
        // A leaf is stored as its commitment's own 32 bytes.
        let mut holds = conn
            .prepare(
                "SELECT EXISTS(SELECT 1 FROM commitment_tree_shards \
                 WHERE instr(shard_data, ?1) > 0)",
            )
            .map_err(unread)?;
        for cmx in cmxs {
            if holds
                .query_row([cmx.as_slice()], |row| row.get(0))
                .map_err(unread)?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The subwallets that have been scanned, whose hosts hold a scan position too.
    pub(super) fn scanned_subwallets(&self) -> Vec<SubwalletId> {
        self.subwallets
            .iter()
            .filter(|(_, state)| state.last_scanned_index.is_some())
            .map(|(id, _)| *id)
            .collect()
    }

    /// Move every scan position back to the first note.
    pub(super) fn rewind_scan_positions(&mut self) {
        for state in self.subwallets.values_mut() {
            state.last_synced_index = 0;
        }
    }

    /// Record, durably, that the trees have to be emptied before a scan reads on.
    pub(super) fn mark_restart_due(&self) -> Result<(), FileShieldedStoreError> {
        Self::lock_recovery(&self.pending_conn)?
            .execute(
                "INSERT OR REPLACE INTO shielded_store_meta (key, value) VALUES ('restart_due', 1)",
                [],
            )
            .map(|_| ())
            .map_err(|e| FileShieldedStoreError::Storage(format!("mark restart due: {e}")))
    }

    pub(super) fn is_restart_due(&self) -> Result<bool, FileShieldedStoreError> {
        Self::lock_recovery(&self.pending_conn)?
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM shielded_store_meta WHERE key = 'restart_due')",
                [],
                |row| row.get(0),
            )
            .map_err(|e| FileShieldedStoreError::Storage(format!("read restart due: {e}")))
    }

    /// Empty the shared commitment tree back to zero leaves, durably.
    pub(super) fn reset_commitment_tree(&mut self) -> Result<(), FileShieldedStoreError> {
        let size = self.tree_size()?;
        self.raise_largest_tree_size(size)?;
        let mut tree = self.lock_tree()?;

        {
            let conn = Self::open_tuned_connection(&self.path)?;
            // Whole or not at all: a scan takes the leaves a half emptied tree kept for scanned.
            conn.execute_batch(
                "BEGIN IMMEDIATE;
                 DELETE FROM commitment_tree_checkpoint_marks_removed;
                 DELETE FROM commitment_tree_checkpoints;
                 DELETE FROM commitment_tree_shards;
                 DELETE FROM commitment_tree_cap;
                 COMMIT;",
            )
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("reset commitment tree tables: {e}"))
            })?;

            // Checkpoint with TRUNCATE before closing: a crash can skip the clean-close
            // checkpoint. The main database must be left empty, not just have deletions appended
            // to the WAL.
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

    /// Empty the commitment tree and the token pools' leaves and scan positions, durably, and settle
    /// a restart that was due. One that fails at any step stays due: to empty the trees again is
    /// harmless, since no scan starts meanwhile.
    pub(super) fn restart_trees(&mut self) -> Result<(), FileShieldedStoreError> {
        {
            let mut conn = self.pending_conn.lock().expect("pending_conn mutex");
            super::token_pool::restart_scans(&mut conn).map_err(|e| {
                FileShieldedStoreError::Storage(format!("restart token pool scans: {e}"))
            })?;
        }
        self.reset_commitment_tree()?;
        // A tree that kept its leaves would make the next scan skip every note it fetches.
        match self.tree_size()? {
            0 => self.clear_restart_due(),
            leaves => Err(FileShieldedStoreError::Storage(format!(
                "commitment tree still has {leaves} leaves after reset"
            ))),
        }
    }

    fn clear_restart_due(&self) -> Result<(), FileShieldedStoreError> {
        Self::lock_recovery(&self.pending_conn)?
            .execute(
                "DELETE FROM shielded_store_meta WHERE key = 'restart_due'",
                [],
            )
            .map(|_| ())
            .map_err(|e| FileShieldedStoreError::Storage(format!("clear restart due: {e}")))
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
        // When the record was first saved, and whether it outlived the removal of its wallet
        // ([`ShieldedStore::purge_wallet`]). Neither is part of [`PendingRedrive`]: a record
        // saved again keeps both.
        if !columns.iter().any(|existing| existing == "started_at_ms") {
            pending_conn
                .execute(
                    "ALTER TABLE shielded_pending_spends ADD COLUMN started_at_ms INTEGER",
                    [],
                )
                .map_err(|e| {
                    FileShieldedStoreError::Storage(format!("upgrade pending schema: {e}"))
                })?;
        }
        if !columns.iter().any(|existing| existing == "wallet_removed") {
            pending_conn
                .execute(
                    "ALTER TABLE shielded_pending_spends \
                     ADD COLUMN wallet_removed INTEGER NOT NULL DEFAULT 0",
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
        tip_recipients::create_table(&mut pending_conn).map_err(|e| {
            FileShieldedStoreError::Storage(format!("create tip recipients table: {e}"))
        })?;
        untold_rotations::create_table(&pending_conn).map_err(|e| {
            FileShieldedStoreError::Storage(format!("create untold rotations table: {e}"))
        })?;
        shown_contact_codes::create_table(&pending_conn).map_err(|e| {
            FileShieldedStoreError::Storage(format!("create shown codes table: {e}"))
        })?;
        let mut store = Self {
            tree: Mutex::new(tree),
            path,
            max_checkpoints,
            subwallets: SignalledSubwallets::new(),
            pending_conn: Mutex::new(pending_conn),
            paid_contact_requests: BTreeMap::new(),
            unloaded_private_contact_payments: BTreeSet::new(),
            unloaded_key_exchange_requests: BTreeSet::new(),
            unloaded_note_spends: BTreeSet::new(),
            damaged_transfers: Vec::new(),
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
        let conn = Self::lock_recovery(&self.pending_conn)?;
        raise_meta(&conn, "largest_tree_size", size)?;
        read_meta(&conn, "largest_tree_size")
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
                        PaidContactRequest::from_bytes(&bytes)
                            .map_or(SavedContactRequest::Unreadable, |payment| {
                                SavedContactRequest::Readable(payment)
                            }),
                    ),
                    Err(_) => Some(SavedContactRequest::Unreadable),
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
            let through_key_exchange = classifiable_st_bytes
                .as_deref()
                .and_then(Self::appends_key_exchange_request)
                == Some(true);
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
                        if kind == SHIELDED_TRANSFER_KIND {
                            self.damaged_transfers.extend(
                                classifiable_st_bytes.map(|bytes| (readable_wallet_id, bytes)),
                            );
                        }
                        if through_key_exchange {
                            self.unloaded_key_exchange_requests
                                .insert(readable_wallet_id);
                        }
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
                        if kind == SHIELDED_TRANSFER_KIND {
                            self.damaged_transfers.extend(
                                classifiable_st_bytes.map(|bytes| (readable_wallet_id, bytes)),
                            );
                        }
                        if through_key_exchange {
                            self.unloaded_key_exchange_requests
                                .insert(readable_wallet_id);
                        }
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
                if through_key_exchange {
                    self.unloaded_key_exchange_requests
                        .insert(readable_wallet_id);
                }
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
                self.paid_contact_requests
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
            StateTransition::ShieldedTransfer(_) => Some(SHIELDED_TRANSFER_KIND),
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

    /// Delete the record of `id`'s spend `activity_id` and, in the same
    /// transaction, decide the tip recipient staged with it by `executed`:
    /// `Some(true)` the spend's own transition executed, `Some(false)` it can
    /// never execute, `None` neither is proven (its notes were seen spent,
    /// which another transition may have done), so the staged row stays,
    /// undecided ([`ShieldedStore::arm_tip_redrive`]).
    fn delete_redrive_row(
        &self,
        id: SubwalletId,
        activity_id: &[u8; 32],
        executed: Option<bool>,
    ) -> Result<(), FileShieldedStoreError> {
        let mut conn = self.pending_conn.lock().expect("pending_conn mutex");
        let tx = conn
            .transaction()
            .map_err(|e| FileShieldedStoreError::Storage(format!("begin redrive delete: {e}")))?;
        if executed != Some(false) {
            keep_block_of_key_exchange_payment(&tx, id, activity_id)?;
        }
        tx.execute(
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
        if let Some(executed) = executed {
            tip_recipients::settle_spend(&tx, id, activity_id, executed).map_err(|e| {
                FileShieldedStoreError::Storage(format!("settle tip recipient: {e}"))
            })?;
        }
        tx.commit()
            .map_err(|e| FileShieldedStoreError::Storage(format!("commit redrive delete: {e}")))
    }

    /// Delete `id`'s records of spends that consume `nullifier`, released as
    /// unable to execute, and, in the same transaction, drop the tip recipient
    /// staged with each whose notes are all still unspent. A record with a
    /// note seen spent may have executed (a delete of it that failed earlier
    /// left it on file), so its staged recipient stays undecided, as does the
    /// one of a record whose activity id does not read back: it then reviews
    /// as possibly paid, never as free.
    fn delete_redrive_rows_containing(
        &self,
        id: SubwalletId,
        nullifier: &[u8; 32],
    ) -> Result<(), FileShieldedStoreError> {
        let mut conn = self.pending_conn.lock().expect("pending_conn mutex");
        let tx = conn
            .transaction()
            .map_err(|e| FileShieldedStoreError::Storage(format!("begin redrive delete: {e}")))?;
        let mut stmt = tx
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
                tx.execute(
                    "DELETE FROM shielded_pending_spends \
                     WHERE wallet_id = ?1 AND account_index = ?2 AND activity_id = ?3",
                    rusqlite::params![id.wallet_id.as_slice(), id.account_index, activity_id],
                )
                .map_err(|e| FileShieldedStoreError::Storage(format!("delete redrive row: {e}")))?;
                let Ok(activity_id) = <[u8; 32]>::try_from(activity_id.as_slice()) else {
                    tracing::warn!(
                        account = id.account_index,
                        "a released spend's record has an activity id that does not read back; \
                         a tip staged with it stays undecided"
                    );
                    continue;
                };
                let some_spent = self.subwallets.get(&id).is_some_and(|subwallet| {
                    nullifiers
                        .as_chunks::<32>()
                        .0
                        .iter()
                        .any(|spent| subwallet.is_spent(spent))
                });
                if !some_spent {
                    tip_recipients::settle_spend(&tx, id, &activity_id, false).map_err(|e| {
                        FileShieldedStoreError::Storage(format!("drop tip recipient: {e}"))
                    })?;
                }
            }
        }
        tx.commit()
            .map_err(|e| FileShieldedStoreError::Storage(format!("commit redrive delete: {e}")))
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

    fn reserved_balance(&self, id: SubwalletId) -> Result<u64, Self::Error> {
        self.subwallets
            .get(&id)
            .map_or(Some(0), SubwalletState::reserved_balance)
            .ok_or_else(|| {
                FileShieldedStoreError::Storage("reserved shielded balance exceeds u64".into())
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
        let conn = Self::lock_recovery(&self.pending_conn)?;
        super::token_pool::sweep_height(&conn)
            .map_err(|e| FileShieldedStoreError::Storage(e.to_string()))
    }

    fn note_key_exchange_settled(
        &mut self,
        wallet_id: WalletId,
        height: u64,
    ) -> Result<(), Self::Error> {
        let conn = Self::lock_recovery(&self.pending_conn)?;
        raise_meta(&conn, &key_exchange_settled_key(wallet_id), height)
    }

    fn key_exchange_settled_height(&self, wallet_id: WalletId) -> Result<u64, Self::Error> {
        let conn = Self::lock_recovery(&self.pending_conn)?;
        read_meta(&conn, &key_exchange_settled_key(wallet_id))
    }

    fn held_notes_end(&self, id: SubwalletId) -> Result<u64, Self::Error> {
        Ok(self
            .subwallets
            .get(&id)
            .map_or(0, SubwalletState::held_notes_end))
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
            if let Err(e) = self.delete_redrive_row(id, activity_id, None) {
                tracing::warn!(
                    error = %e,
                    "redrive row deletion failed after mark_spent; a stale row may \
                     rehydrate on the next open (self-heals via reconcile/prune)"
                );
            }
            self.paid_contact_requests.remove(&(id, *activity_id));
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
        self.arm_redrive_paying_for(id, redrive, None, &[], None)
    }

    fn arm_tip_redrive(
        &mut self,
        id: SubwalletId,
        redrive: PendingRedrive,
        tip: &TipStage,
    ) -> Result<(), Self::Error> {
        self.arm_redrive_paying_for(id, redrive, None, &[], Some(tip))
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
        let payment = PaidContactRequest::Private(payment);
        self.arm_redrive_paying_for(id, redrive, Some(payment), &records, None)
    }

    fn arm_key_exchange_request(
        &mut self,
        id: SubwalletId,
        redrive: PendingRedrive,
        pair: ContactRequestPair,
    ) -> Result<(), Self::Error> {
        let payment = PaidContactRequest::ThroughKeyExchange(pair);
        self.arm_redrive_paying_for(id, redrive, Some(payment), &[], None)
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
            tip_recipients::settle_spend(&tx, id, activity_id, false).map_err(|e| {
                FileShieldedStoreError::Storage(format!("drop retired tip recipient: {e}"))
            })?;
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
        self.paid_contact_requests.remove(&(id, *activity_id));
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
        Self::refuse_unloaded_contact_requests(&self.unloaded_private_contact_payments, wallet_id)?;
        let mut payments = Vec::new();
        for (id, redrive) in self.pending_redrives_for_wallet(wallet_id)? {
            match self.paid_contact_requests.get(&(id, redrive.activity_id)) {
                None
                | Some(SavedContactRequest::Readable(PaidContactRequest::ThroughKeyExchange(_))) => {
                }
                Some(SavedContactRequest::Readable(PaidContactRequest::Private(payment))) => {
                    payments.push((redrive, *payment));
                }
                Some(SavedContactRequest::Unreadable) => {
                    return Err(Self::unreadable_contact_request(id));
                }
            }
        }
        Ok(payments)
    }

    fn key_exchange_request_redrives_for_wallet(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<(u32, PendingRedrive, ContactRequestPair)>, Self::Error> {
        Self::refuse_unloaded_contact_requests(&self.unloaded_key_exchange_requests, wallet_id)?;
        let mut requests = Vec::new();
        for (id, redrive) in self.pending_redrives_for_wallet(wallet_id)? {
            match self.paid_contact_requests.get(&(id, redrive.activity_id)) {
                None | Some(SavedContactRequest::Readable(PaidContactRequest::Private(_))) => {}
                Some(SavedContactRequest::Readable(PaidContactRequest::ThroughKeyExchange(
                    pair,
                ))) => {
                    requests.push((id.account_index, redrive, *pair));
                }
                Some(SavedContactRequest::Unreadable) => {
                    if Self::appends_key_exchange_request(&redrive.st_bytes) != Some(false) {
                        return Err(Self::unreadable_contact_request(id));
                    }
                }
            }
        }
        Ok(requests)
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

    fn redrive_attempts(&self, id: SubwalletId, activity_id: &[u8; 32]) -> Option<u32> {
        self.subwallets
            .get(&id)
            .and_then(|sw| sw.redrive_attempts(activity_id))
    }

    fn set_redrive_attempts(
        &mut self,
        id: SubwalletId,
        activity_id: &[u8; 32],
        attempts: u32,
    ) -> Result<bool, Self::Error> {
        if self.redrive_attempts(id, activity_id).is_none() {
            return Ok(false);
        }
        {
            let conn = self.pending_conn.lock().expect("pending_conn mutex");
            conn.execute(
                "UPDATE shielded_pending_spends SET attempts = ?4 \
                 WHERE wallet_id = ?1 AND account_index = ?2 AND activity_id = ?3",
                rusqlite::params![
                    id.wallet_id.as_slice(),
                    id.account_index,
                    activity_id.as_slice(),
                    attempts,
                ],
            )
            .map_err(|e| FileShieldedStoreError::Storage(format!("set redrive attempts: {e}")))?;
        }
        Ok(self
            .subwallets
            .get_mut(&id)
            .is_some_and(|sw| sw.set_redrive_attempts(activity_id, attempts)))
    }

    fn clear_redrive(
        &mut self,
        id: SubwalletId,
        activity_id: &[u8; 32],
    ) -> Result<(), Self::Error> {
        self.delete_redrive_row(id, activity_id, Some(true))?;
        if let Some(sw) = self.subwallets.get_mut(&id) {
            sw.clear_redrive(activity_id);
        }
        self.paid_contact_requests.remove(&(id, *activity_id));
        Ok(())
    }

    fn clear_unexecuted_redrive(
        &mut self,
        id: SubwalletId,
        activity_id: &[u8; 32],
    ) -> Result<(), Self::Error> {
        self.delete_redrive_row(id, activity_id, Some(false))?;
        if let Some(sw) = self.subwallets.get_mut(&id) {
            sw.clear_redrive(activity_id);
        }
        self.paid_contact_requests.remove(&(id, *activity_id));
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
        state.completed_a_scan = true;
        state.balance_source = ShieldedBalanceSource::ScannedThisSession;
        Ok(())
    }

    fn purge_wallet(&mut self, wallet_id: WalletId) -> Result<(), Self::Error> {
        // Removing the wallet does not cancel a transfer that may have been sent.
        let kept: Vec<(SubwalletId, SubwalletState)> = self
            .subwallets
            .iter()
            .filter(|(id, _)| id.wallet_id == wallet_id)
            .filter_map(|(id, state)| Some((*id, state.kept_through_removal()?)))
            .collect();
        let kept_damaged: Vec<(Option<WalletId>, Vec<u8>)> = self
            .damaged_transfers_of(wallet_id)
            .into_iter()
            .filter(|(owner, _)| owner.is_some())
            .cloned()
            .collect();
        {
            let mut conn = self.pending_conn.lock().expect("pending_conn mutex");
            let tx = conn
                .transaction()
                .map_err(|e| FileShieldedStoreError::Storage(format!("begin wallet purge: {e}")))?;
            // Mark the rows that stay, delete every other row of the wallet, then leave the
            // mark that says they outlived their wallet.
            for (id, state) in &kept {
                for activity_id in state
                    .redrives
                    .keys()
                    .chain(state.quarantined_redrives.keys())
                {
                    tx.execute(
                        "UPDATE shielded_pending_spends SET wallet_removed = 2 \
                         WHERE wallet_id = ?1 AND account_index = ?2 AND activity_id = ?3",
                        rusqlite::params![
                            wallet_id.as_slice(),
                            id.account_index,
                            activity_id.as_slice()
                        ],
                    )
                    .map_err(|e| {
                        FileShieldedStoreError::Storage(format!("keep an open transfer: {e}"))
                    })?;
                }
            }
            for (_, st_bytes) in &kept_damaged {
                tx.execute(
                    "UPDATE shielded_pending_spends SET wallet_removed = 2 \
                     WHERE wallet_id = ?1 AND st_bytes = ?2",
                    rusqlite::params![wallet_id.as_slice(), st_bytes],
                )
                .map_err(|e| {
                    FileShieldedStoreError::Storage(format!("keep a damaged transfer: {e}"))
                })?;
            }
            tx.execute(
                "DELETE FROM shielded_pending_spends WHERE wallet_id = ?1 AND wallet_removed != 2",
                rusqlite::params![wallet_id.as_slice()],
            )
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("purge pending spends for wallet: {e}"))
            })?;
            tx.execute(
                "UPDATE shielded_pending_spends SET wallet_removed = 1 WHERE wallet_id = ?1",
                rusqlite::params![wallet_id.as_slice()],
            )
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!("mark the kept open transfers: {e}"))
            })?;
            // The rows these releases were given for are deleted above.
            for (owner, st_bytes) in &self.damaged_transfers {
                if *owner == Some(wallet_id) {
                    tx.execute(
                        "DELETE FROM shielded_store_meta WHERE key = ?1",
                        rusqlite::params![Self::damaged_release_key(wallet_id, st_bytes)],
                    )
                    .map_err(|e| {
                        FileShieldedStoreError::Storage(format!("forget a release: {e}"))
                    })?;
                }
            }
            tx.execute(
                "DELETE FROM shielded_store_meta WHERE key = ?1",
                [key_exchange_settled_key(wallet_id)],
            )
            .map_err(|e| {
                FileShieldedStoreError::Storage(format!(
                    "purge the settled block of a key exchange for wallet: {e}"
                ))
            })?;
            tip_recipients::purge_wallet(&tx, wallet_id).map_err(|e| {
                FileShieldedStoreError::Storage(format!("purge tip recipients for wallet: {e}"))
            })?;
            untold_rotations::purge_wallet(&tx, wallet_id).map_err(|e| {
                FileShieldedStoreError::Storage(format!("purge untold rotations for wallet: {e}"))
            })?;
            shown_contact_codes::purge_wallet(&tx, wallet_id).map_err(|e| {
                FileShieldedStoreError::Storage(format!("purge shown codes for wallet: {e}"))
            })?;
            super::pending_batches::purge_wallet(&tx, wallet_id).map_err(|e| {
                FileShieldedStoreError::Storage(format!("purge pending batches for wallet: {e}"))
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
        self.subwallets.extend(kept);
        self.paid_contact_requests
            .retain(|(id, _), _| id.wallet_id != wallet_id);
        self.unloaded_private_contact_payments
            .remove(&Some(wallet_id));
        self.unloaded_key_exchange_requests.remove(&Some(wallet_id));
        if kept_damaged.is_empty() {
            self.unloaded_note_spends.remove(&Some(wallet_id));
        }
        self.damaged_transfers
            .retain(|(owner, _)| *owner != Some(wallet_id));
        self.damaged_transfers.extend(kept_damaged);
        Ok(())
    }

    fn purge_subwallet(&mut self, id: SubwalletId) -> Result<(), Self::Error> {
        {
            let conn = self.pending_conn.lock().expect("pending_conn mutex");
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

    fn legacy_anchor_tree_bound(&self) -> Option<u64> {
        self.legacy_anchor_tree_bound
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

    async fn set_refused_on_arrival(
        &self,
        intent_id: [u8; 32],
        refused_on_arrival: bool,
    ) -> Result<bool, PlatformWalletError> {
        let store = self.read().await;
        let conn = store.pending_conn.lock().map_err(|e| {
            PlatformWalletError::ShieldedStoreError(format!("pending_conn mutex: {e}"))
        })?;
        super::pending_batches::set_refused_on_arrival(&conn, &intent_id, refused_on_arrival)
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
        transitions: &[&StateTransitionInForm],
    ) -> Result<(), PlatformWalletError> {
        let store = self.read().await;
        let mut conn = store.pending_conn.lock().map_err(|e| {
            PlatformWalletError::ShieldedStoreError(format!("pending_conn mutex: {e}"))
        })?;
        super::pending_batches::store_signed(&mut conn, batch, transitions)
    }
}

#[cfg(test)]
pub(super) mod tests;
