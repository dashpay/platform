//! Last-confirmed tip recipients per `(wallet_id, normalized DPNS label)`.
//! Persisted in the shielded store's recovery connection; survives Clear, dropped on wallet removal.

use rusqlite::{params, Connection, OptionalExtension};

use crate::wallet::platform_wallet::WalletId;

/// `(identity_id, raw_orchard_address)` of a confirmed tip recipient.
pub(super) type ConfirmedTipRecipient = ([u8; 32], [u8; 43]);

pub(super) fn create_table(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute(
        "CREATE TABLE IF NOT EXISTS shielded_tip_recipients (
            wallet_id   BLOB NOT NULL,
            label       TEXT NOT NULL,
            identity_id BLOB NOT NULL,
            address     BLOB NOT NULL,
            PRIMARY KEY (wallet_id, label)
        )",
        [],
    )?;
    Ok(())
}

/// Raw stored `(identity_id, address)` for `(wallet_id, label)`; caller validates widths.
pub(super) fn confirmed(
    conn: &Connection,
    wallet_id: WalletId,
    label: &str,
) -> rusqlite::Result<Option<(Vec<u8>, Vec<u8>)>> {
    conn.query_row(
        "SELECT identity_id, address FROM shielded_tip_recipients \
         WHERE wallet_id = ?1 AND label = ?2",
        params![wallet_id.as_slice(), label],
        |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?)),
    )
    .optional()
}

/// Upsert the confirmed recipient for `(wallet_id, label)`.
pub(super) fn confirm(
    conn: &Connection,
    wallet_id: WalletId,
    label: &str,
    recipient: &ConfirmedTipRecipient,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO shielded_tip_recipients \
         (wallet_id, label, identity_id, address) VALUES (?1, ?2, ?3, ?4)",
        params![
            wallet_id.as_slice(),
            label,
            recipient.0.as_slice(),
            recipient.1.as_slice()
        ],
    )?;
    Ok(())
}

/// Drop every confirmed tip recipient for `wallet_id`.
pub(super) fn purge_wallet(conn: &Connection, wallet_id: WalletId) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM shielded_tip_recipients WHERE wallet_id = ?1",
        params![wallet_id.as_slice()],
    )?;
    Ok(())
}
