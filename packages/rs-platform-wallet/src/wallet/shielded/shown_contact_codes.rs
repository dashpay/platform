//! The contact codes this device showed that hold a key for a request through a key exchange: which
//! identity showed one, until when it is valid, and the bytes that were shown, by which a proof made
//! from it is checked without a signer.
//!
//! A request that proves it came from a code is told apart from others only where the code is recorded
//! here, for the identity the request is to (`network::contact_code`). A row is written before its code
//! is shown. It outlives the code by [`KEPT_AFTER_EXPIRY_SECS`], for a request that was sent in time and
//! is read later, and is dropped the next time any code is recorded after that.
//!
//! They are in the shielded store's file. A file deleted, a wallet restored from its phrase and another
//! device have none: a request from such a code is an ordinary one there.

use platform_encryption::AUTO_ACCEPT_LEN;
use rusqlite::{params, Connection, OptionalExtension};

use crate::wallet::platform_wallet::WalletId;

/// How long a row outlives its code: 30 days.
const KEPT_AFTER_EXPIRY_SECS: u64 = 30 * 24 * 3_600;

pub(super) fn create_table(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS shielded_shown_contact_codes (
            wallet_id BLOB    NOT NULL CHECK (length(wallet_id) = 32),
            owner     BLOB    NOT NULL CHECK (length(owner) = 32),
            expiry    INTEGER NOT NULL CHECK (expiry BETWEEN 0 AND 4294967295),
            code      BLOB    NOT NULL CHECK (length(code) = 38),
            PRIMARY KEY (wallet_id, owner, expiry)
        )",
    )
}

/// Records that `owner` shows `code`, valid until `expiry`, and drops the rows kept long enough at
/// `now_secs`.
pub(super) fn record(
    conn: &Connection,
    wallet_id: WalletId,
    owner: &[u8; 32],
    expiry: u32,
    code: &[u8; AUTO_ACCEPT_LEN],
    now_secs: u64,
) -> rusqlite::Result<()> {
    let kept_from = now_secs.saturating_sub(KEPT_AFTER_EXPIRY_SECS);
    conn.execute(
        "DELETE FROM shielded_shown_contact_codes WHERE expiry < ?1",
        params![i64::try_from(kept_from).unwrap_or(i64::MAX)],
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO shielded_shown_contact_codes (wallet_id, owner, expiry, code)
             VALUES (?1, ?2, ?3, ?4)",
        params![wallet_id, owner, expiry, code],
    )
    .map(drop)
}

/// The code valid until `expiry` that `owner` showed on this device.
pub(super) fn get(
    conn: &Connection,
    wallet_id: WalletId,
    owner: &[u8; 32],
    expiry: u32,
) -> rusqlite::Result<Option<[u8; AUTO_ACCEPT_LEN]>> {
    conn.query_row(
        "SELECT code FROM shielded_shown_contact_codes
             WHERE wallet_id = ?1 AND owner = ?2 AND expiry = ?3",
        params![wallet_id, owner, expiry],
        |row| row.get(0),
    )
    .optional()
}

pub(super) fn purge_wallet(conn: &Connection, wallet_id: WalletId) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM shielded_shown_contact_codes WHERE wallet_id = ?1",
        params![wallet_id],
    )
    .map(drop)
}
