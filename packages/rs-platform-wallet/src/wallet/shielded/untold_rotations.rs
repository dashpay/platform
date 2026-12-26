//! The rotations of contact requests through a key exchange that a read found and no call has given to
//! its caller yet: the app that asked for it was ended, no node answered, or another device of the seed
//! sent it. The user may still see the request before it, so the next rotation they ask for is answered
//! with this one, and nothing is paid, however often the app was started again meanwhile.
//!
//! This is the only place that says so, with nothing in memory beside it. A row is written before its
//! rotation is tracked, and is not written again once it is dropped, as the rotation is tracked then.
//!
//! They are in the shielded store's file, which every wallet that can pay for a rotation has. A file
//! deleted, or a wallet restored from its phrase, has none.

use rusqlite::{params, Connection};

use super::store::ContactRequestPair;
use crate::wallet::platform_wallet::WalletId;

pub(super) fn create_table(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS shielded_untold_rotations (
            wallet_id         BLOB    NOT NULL CHECK (length(wallet_id) = 32),
            sender            BLOB    NOT NULL CHECK (length(sender) = 32),
            recipient         BLOB    NOT NULL CHECK (length(recipient) = 32),
            account_reference INTEGER NOT NULL CHECK (account_reference BETWEEN 0 AND 4294967295),
            PRIMARY KEY (wallet_id, sender, recipient)
        )",
    )
}

/// Keeps the rotation of `account_reference`, in place of an earlier one of the same two.
pub(super) fn note(
    conn: &Connection,
    wallet_id: WalletId,
    pair: &ContactRequestPair,
    account_reference: u32,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO shielded_untold_rotations
             (wallet_id, sender, recipient, account_reference) VALUES (?1, ?2, ?3, ?4)",
        params![wallet_id, pair.sender, pair.recipient, account_reference],
    )
    .map(drop)
}

/// Drops the rotation of `account_reference`: a call gives it to its caller. A later one stays.
pub(super) fn told(
    conn: &Connection,
    wallet_id: WalletId,
    pair: &ContactRequestPair,
    account_reference: u32,
) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM shielded_untold_rotations WHERE wallet_id = ?1 AND sender = ?2
             AND recipient = ?3 AND account_reference = ?4",
        params![wallet_id, pair.sender, pair.recipient, account_reference],
    )
    .map(drop)
}

/// Whether the rotation of `account_reference` is kept. One of another reference is not it.
pub(super) fn is_untold(
    conn: &Connection,
    wallet_id: WalletId,
    pair: &ContactRequestPair,
    account_reference: u32,
) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM shielded_untold_rotations WHERE wallet_id = ?1
             AND sender = ?2 AND recipient = ?3 AND account_reference = ?4)",
        params![wallet_id, pair.sender, pair.recipient, account_reference],
        |row| row.get(0),
    )
}

pub(super) fn purge_wallet(conn: &Connection, wallet_id: WalletId) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM shielded_untold_rotations WHERE wallet_id = ?1",
        params![wallet_id],
    )
    .map(drop)
}
