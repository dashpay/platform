//! The rotations of contact requests through a key exchange that a read found and no call has given to
//! its caller yet (`DashPayState::unanswered_rotations`), kept across a restart: the app may be ended
//! between the payment for one and the answer, and be started again any number of times before the
//! user asks once more.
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

pub(super) fn of_wallet(
    conn: &Connection,
    wallet_id: WalletId,
) -> rusqlite::Result<Vec<(ContactRequestPair, u32)>> {
    conn.prepare(
        "SELECT sender, recipient, account_reference FROM shielded_untold_rotations
             WHERE wallet_id = ?1",
    )?
    .query_map(params![wallet_id], |row| {
        let pair = ContactRequestPair {
            sender: row.get(0)?,
            recipient: row.get(1)?,
        };
        Ok((pair, row.get(2)?))
    })?
    .collect()
}

pub(super) fn purge_wallet(conn: &Connection, wallet_id: WalletId) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM shielded_untold_rotations WHERE wallet_id = ?1",
        params![wallet_id],
    )
    .map(drop)
}
