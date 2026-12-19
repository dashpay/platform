//! The recipient a wallet last confirmed for each DPNS name it tipped: the
//! identity the name resolved to and the shielded address its profile
//! published. A tip review compares a fresh resolution against it, so a name
//! that now resolves to another identity or address is shown as changed
//! before the user pays it.
//!
//! A recipient becomes confirmed only once a send to it may have left the
//! wallet. Until the send reports its outcome, its recipient is staged: a
//! staged row ties the name to the address the send pays, so an unresolved
//! payment to it holds back another tip to the name across a restart, but a
//! review never compares against it. A send that sent nothing drops its
//! staged row and leaves the confirmed one as it was.
//!
//! One row of each kind per wallet and normalized DPNS label, in the
//! shielded store's recovery connection. A shielded Clear keeps the rows
//! (they describe what the user confirmed, not scanned state); removing the
//! wallet drops them.

use rusqlite::{params, Connection, OptionalExtension};

use crate::wallet::platform_wallet::WalletId;

/// The identity id and raw Orchard address of a confirmed recipient.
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
    conn.execute(
        "CREATE TABLE IF NOT EXISTS shielded_tip_staged_recipients (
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

/// The stored identity id and address last confirmed for `label` from
/// `wallet_id`, as the row holds them: the caller checks their widths.
pub(super) fn confirmed(
    conn: &Connection,
    wallet_id: WalletId,
    label: &str,
) -> rusqlite::Result<Option<(Vec<u8>, Vec<u8>)>> {
    read(conn, "shielded_tip_recipients", wallet_id, label)
}

/// The stored identity id and address staged for `label` from `wallet_id`
/// by a send that has not reported its outcome, as the row holds them.
pub(super) fn staged(
    conn: &Connection,
    wallet_id: WalletId,
    label: &str,
) -> rusqlite::Result<Option<(Vec<u8>, Vec<u8>)>> {
    read(conn, "shielded_tip_staged_recipients", wallet_id, label)
}

fn read(
    conn: &Connection,
    table: &str,
    wallet_id: WalletId,
    label: &str,
) -> rusqlite::Result<Option<(Vec<u8>, Vec<u8>)>> {
    conn.query_row(
        &format!("SELECT identity_id, address FROM {table} WHERE wallet_id = ?1 AND label = ?2"),
        params![wallet_id.as_slice(), label],
        |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?)),
    )
    .optional()
}

fn write(
    conn: &Connection,
    table: &str,
    wallet_id: WalletId,
    label: &str,
    recipient: &ConfirmedTipRecipient,
) -> rusqlite::Result<()> {
    conn.execute(
        &format!(
            "INSERT OR REPLACE INTO {table} (wallet_id, label, identity_id, address) \
             VALUES (?1, ?2, ?3, ?4)"
        ),
        params![
            wallet_id.as_slice(),
            label,
            recipient.0.as_slice(),
            recipient.1.as_slice()
        ],
    )?;
    Ok(())
}

/// Stage `recipient` for `label` from `wallet_id`, replacing an earlier
/// staged one: a send to it has not reported its outcome.
pub(super) fn stage(
    conn: &Connection,
    wallet_id: WalletId,
    label: &str,
    recipient: &ConfirmedTipRecipient,
) -> rusqlite::Result<()> {
    write(
        conn,
        "shielded_tip_staged_recipients",
        wallet_id,
        label,
        recipient,
    )
}

/// Drop the recipient staged for `label` from `wallet_id`, if any.
pub(super) fn unstage(conn: &Connection, wallet_id: WalletId, label: &str) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM shielded_tip_staged_recipients WHERE wallet_id = ?1 AND label = ?2",
        params![wallet_id.as_slice(), label],
    )?;
    Ok(())
}

/// Keep `recipient` as the one confirmed for `label` from `wallet_id`,
/// replacing an earlier one, and drop the name's staged recipient, in one
/// transaction.
pub(super) fn confirm(
    conn: &mut Connection,
    wallet_id: WalletId,
    label: &str,
    recipient: &ConfirmedTipRecipient,
) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    write(&tx, "shielded_tip_recipients", wallet_id, label, recipient)?;
    unstage(&tx, wallet_id, label)?;
    tx.commit()
}

/// Drop every recipient `wallet_id` confirmed or staged, as the wallet is
/// removed.
pub(super) fn purge_wallet(conn: &Connection, wallet_id: WalletId) -> rusqlite::Result<()> {
    for table in ["shielded_tip_recipients", "shielded_tip_staged_recipients"] {
        conn.execute(
            &format!("DELETE FROM {table} WHERE wallet_id = ?1"),
            params![wallet_id.as_slice()],
        )?;
    }
    Ok(())
}
