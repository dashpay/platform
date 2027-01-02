//! The C form of a signed transaction stored before it is sent
//! (`CoreChangeSet::pending_broadcasts`).

use dashcore::consensus::encode::{deserialize, serialize};
use dashcore::{Transaction, Txid};
use platform_wallet::changeset::{CoreChangeSet, PendingBroadcast, StoredPendingBroadcasts};
use std::os::raw::c_void;
use std::slice;

/// A signed transaction the wallet is about to send, or a row of one to
/// delete. The host keeps one row per `(wallet_id, txid)` and decides nothing
/// about it: the wallet says when a row goes, and the next load hands back
/// every row that is left. Deleting the wallet deletes its rows.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct PendingBroadcastFFI {
    /// The transaction id, 32 wire-order bytes: the key of the row.
    pub txid: [u8; 32],
    /// When the wallet stored it, in milliseconds since the Unix epoch. `0`
    /// for a row to delete.
    pub stored_at_ms: u64,
    /// The consensus-encoded transaction. Null, with a length of `0`, for a
    /// row to delete.
    pub tx_bytes: *const u8,
    pub tx_bytes_len: usize,
}

/// Carries a round's changes to the stored transactions (see
/// [`PendingBroadcastFFI`]): store or replace a row per entry with bytes, and
/// delete the row of every other entry, if there is one. Fired inside the
/// round's begin/end bracket, after the round's other core callbacks, only on
/// rounds that carry such a change. The deletion of a row comes in the round
/// that brings the record of its transaction, so both commit together or not
/// at all. It comes without a record for a payment that is not sent any more:
/// after a send that failed, after a load, and for a wallet that is created or
/// imported while rows of an earlier one are left, before the host is given
/// the wallet itself. Where the wallet may store nothing beside a row, a round
/// of its own deletes it first: a loaded wallet repeats that round until the
/// host takes it, and a refusal fails the creation or the import.
/// A non-zero return fails the round like any other per-kind callback,
/// and the wallet does not send a transaction whose row was refused. Return
/// `PLATFORM_WALLET_PERSIST_RC_TRANSIENT` when the store could not be read, and
/// `PLATFORM_WALLET_PERSIST_RC_CONSTRAINT` for a row it can never keep: both
/// say that the round changed nothing. A row to store is then not there, and
/// the coins of its transaction are free at once. After any other value it may
/// be there, and they are free only once the wallet has deleted it. A row to
/// delete stays after either answer, and frees nothing.
pub type PersistWalletChangesetPendingBroadcastsFn = unsafe extern "C" fn(
    context: *mut c_void,
    wallet_id: *const u8,
    rows: *const PendingBroadcastFFI,
    rows_count: usize,
) -> i32;

/// Return every row the host keeps for `wallet_id`, in any order, as it was
/// stored. The host allocates the array and the bytes its entries point to,
/// and keeps them valid until Rust hands the array back through the matching
/// free callback. Called for every wallet of a load, and for a wallet that is
/// created or imported, before the host is given it: for one the host does not
/// know, return the rows it has under that id, or none, and success. A
/// non-zero return fails the load or the registration, classified like that of
/// any other load callback.
pub type LoadWalletPendingBroadcastsFn = unsafe extern "C" fn(
    context: *mut c_void,
    wallet_id: *const u8,
    out_rows: *mut *const PendingBroadcastFFI,
    out_count: *mut usize,
) -> i32;

/// Release an array a [`LoadWalletPendingBroadcastsFn`] returned, with the
/// bytes of its entries.
pub type FreeWalletPendingBroadcastsFn =
    unsafe extern "C" fn(context: *mut c_void, rows: *const PendingBroadcastFFI, count: usize);

/// A changeset's pending broadcasts for the persist slot, in txid order.
pub(crate) struct PendingBroadcastRows {
    pub(crate) rows: Vec<PendingBroadcastFFI>,
    /// What the rows point to.
    _bytes: Vec<Vec<u8>>,
}

impl PendingBroadcastRows {
    pub(crate) fn of(changeset: &CoreChangeSet) -> Self {
        let mut rows = Vec::with_capacity(changeset.pending_broadcasts.len());
        let mut bytes = Vec::new();
        for (txid, row) in &changeset.pending_broadcasts {
            let mut entry = PendingBroadcastFFI {
                txid: *txid.as_byte_array(),
                stored_at_ms: 0,
                tx_bytes: std::ptr::null(),
                tx_bytes_len: 0,
            };
            if let Some(row) = row {
                // Moving the vector below does not move what it holds.
                let transaction = serialize(&row.transaction);
                entry.stored_at_ms = row.stored_at_ms;
                entry.tx_bytes = transaction.as_ptr();
                entry.tx_bytes_len = transaction.len();
                bytes.push(transaction);
            }
            rows.push(entry);
        }
        Self {
            rows,
            _bytes: bytes,
        }
    }
}

/// Read the rows a host handed back. A row whose bytes are not the
/// transaction it is stored under is reported by its txid, not left out: the
/// wallet deletes it.
///
/// # Safety
/// `rows` must point to `count` entries whose bytes are valid, or `count`
/// must be `0`.
pub(crate) unsafe fn read_pending_broadcasts(
    rows: *const PendingBroadcastFFI,
    count: usize,
) -> StoredPendingBroadcasts {
    let mut stored = StoredPendingBroadcasts::default();
    if rows.is_null() || count == 0 {
        return stored;
    }
    for row in slice::from_raw_parts(rows, count) {
        let txid = Txid::from_byte_array(row.txid);
        let transaction = (!row.tx_bytes.is_null())
            .then(|| slice::from_raw_parts(row.tx_bytes, row.tx_bytes_len))
            .and_then(|bytes| deserialize::<Transaction>(bytes).ok())
            .filter(|transaction| transaction.txid() == txid);
        match transaction {
            Some(transaction) => stored.rows.push(PendingBroadcast {
                transaction,
                stored_at_ms: row.stored_at_ms,
            }),
            None => stored.unreadable.push(txid),
        }
    }
    stored
}
