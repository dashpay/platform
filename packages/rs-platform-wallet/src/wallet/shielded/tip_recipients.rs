//! The recipient a wallet last confirmed for each DPNS name it tipped, per
//! paying identity or account: the identity the name resolved to and the
//! shielded address its profile published. A tip review compares a fresh
//! resolution against it, so a name that now resolves to another identity or
//! address is shown as changed before the user pays it.
//!
//! A recipient becomes confirmed only once the transfer's own transition is
//! proven executed. Until then it is staged: a staged row is written with the
//! saved record of the transfer that pays it, in the same transaction, and
//! keyed by that record's spend (its account and activity id). The send seeing
//! its transfer execute, a chain confirmation of the transfer's outputs, or a
//! scan reading the transfer's own action spending its note confirms the
//! recipient and drops the name's staged rows up to its own, also when the
//! record is already gone; the spend proven unable to
//! execute (never delivered, its anchor pruned while its notes are unspent,
//! its note spent by another transition) drops its staged row and leaves the
//! confirmed one as it was. A note merely seen spent (a scan, a restored
//! snapshot) proves neither: the record goes and the row stays undecided. A
//! staged row whose record is gone that way, without being decided, is a
//! payment that may have been made: a review reports it.
//!
//! The confirmed rows are keyed by wallet, payer and normalized DPNS label; the
//! staged rows by wallet and spend, read by wallet, payer and label. All of
//! them live in the shielded store's recovery connection, beside the records.
//! A resync keeps them (they describe what the user paid, not scanned state);
//! removing the wallet drops them.

use rusqlite::{params, Connection, OptionalExtension, Transaction};

use super::store::{SubwalletId, TipStage};
use super::tip_payment::ShieldedTipSource;
use crate::wallet::platform_wallet::WalletId;

pub(super) type ConfirmedTipRecipient = ([u8; 32], [u8; 43]);

/// A staged recipient as its row holds it, and whether the saved record of
/// the transfer that pays it is still on file.
pub(super) struct StagedRow {
    pub(super) identity_id: Vec<u8>,
    pub(super) address: Vec<u8>,
    pub(super) record_on_file: bool,
}

/// The stored form of a payer: the 32-byte id of the paying identity, or the
/// 4-byte big-endian number of the paying account. The lengths differ, so the
/// two never collide, and neither is [`ANY_PAYER`]. The tip send and review
/// key their rows by the canonical payer (`PlatformWallet::tip_payer_key`), so
/// one paying account has one key.
pub(crate) fn payer_key(source: ShieldedTipSource) -> Vec<u8> {
    match source {
        ShieldedTipSource::Identity(identity_id) => identity_id.to_buffer().to_vec(),
        ShieldedTipSource::Account(account) => account.to_be_bytes().to_vec(),
    }
}

const CONFIRMED_TABLE: &str = "CREATE TABLE shielded_tip_recipients (
    wallet_id   BLOB NOT NULL,
    payer       BLOB NOT NULL,
    label       TEXT NOT NULL,
    identity_id BLOB NOT NULL,
    address     BLOB NOT NULL,
    PRIMARY KEY (wallet_id, payer, label)
)";

const STAGED_TABLE: &str = "CREATE TABLE shielded_tip_staged_recipients (
    wallet_id     BLOB    NOT NULL,
    account_index INTEGER NOT NULL,
    activity_id   BLOB    NOT NULL,
    payer         BLOB    NOT NULL,
    label         TEXT    NOT NULL,
    identity_id   BLOB    NOT NULL,
    address       BLOB    NOT NULL,
    PRIMARY KEY (wallet_id, account_index, activity_id)
)";

/// The payer of a confirmed row migrated from the shipped layout (v5.1), which
/// kept one recipient per wallet and name whoever paid: a baseline every payer
/// of the wallet compares against until its own confirmation for the name
/// replaces it ([`confirmed`]). A real payer key is never empty.
const ANY_PAYER: &[u8] = &[];

/// Create the tables, bringing an older store to the current layout, in one
/// transaction; a repeat open changes nothing.
///
/// - `shielded_tip_recipients` of the shipped layout (keyed by wallet and name,
///   released in v5.1) is migrated, never dropped: each row is kept with the
///   payer [`ANY_PAYER`].
/// - `shielded_tip_staged_recipients` of an unreleased layout (not tied to a
///   record) is dropped and recreated: it never shipped.
pub(super) fn create_table(conn: &mut Connection) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    let columns = |table: &str| -> rusqlite::Result<Vec<String>> {
        tx.prepare(&format!("PRAGMA table_info({table})"))?
            .query_map([], |row| row.get::<_, String>(1))?
            .collect()
    };
    let confirmed = columns("shielded_tip_recipients")?;
    if !confirmed.is_empty() && !confirmed.iter().any(|column| column == "payer") {
        tx.execute(
            "ALTER TABLE shielded_tip_recipients RENAME TO shielded_tip_recipients_v1",
            [],
        )?;
        tx.execute(CONFIRMED_TABLE, [])?;
        tx.execute(
            "INSERT INTO shielded_tip_recipients              (wallet_id, payer, label, identity_id, address)              SELECT wallet_id, ?1, label, identity_id, address FROM shielded_tip_recipients_v1",
            params![ANY_PAYER],
        )?;
        tx.execute("DROP TABLE shielded_tip_recipients_v1", [])?;
    }
    let staged = columns("shielded_tip_staged_recipients")?;
    if !staged.is_empty() && !staged.iter().any(|column| column == "activity_id") {
        tx.execute("DROP TABLE shielded_tip_staged_recipients", [])?;
    }
    for ddl in [CONFIRMED_TABLE, STAGED_TABLE] {
        tx.execute(
            &ddl.replacen("CREATE TABLE", "CREATE TABLE IF NOT EXISTS", 1),
            [],
        )?;
    }
    tx.execute(
        "CREATE INDEX IF NOT EXISTS shielded_tip_staged_by_name \
         ON shielded_tip_staged_recipients (wallet_id, payer, label)",
        [],
    )?;
    tx.commit()
}

/// The recipient `payer` confirmed for `label` from `wallet_id`, or, when it
/// confirmed none, the wallet-wide baseline migrated from the shipped layout
/// ([`ANY_PAYER`]).
pub(super) fn confirmed(
    conn: &Connection,
    wallet_id: WalletId,
    payer: &[u8],
    label: &str,
) -> rusqlite::Result<Option<(Vec<u8>, Vec<u8>)>> {
    conn.query_row(
        "SELECT identity_id, address FROM shielded_tip_recipients \
         WHERE wallet_id = ?1 AND payer IN (?2, ?4) AND label = ?3 \
         ORDER BY payer = ?4 LIMIT 1",
        params![wallet_id.as_slice(), payer, label, ANY_PAYER],
        |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?)),
    )
    .optional()
}

/// Every recipient staged for `label` from `wallet_id` by `payer`, oldest
/// first, each with whether its transfer's record is still on file.
pub(super) fn staged(
    conn: &Connection,
    wallet_id: WalletId,
    payer: &[u8],
    label: &str,
) -> rusqlite::Result<Vec<StagedRow>> {
    conn.prepare(
        "SELECT s.identity_id, s.address, EXISTS (SELECT 1 FROM shielded_pending_spends p \
           WHERE p.wallet_id = s.wallet_id AND p.account_index = s.account_index \
           AND p.activity_id = s.activity_id) \
         FROM shielded_tip_staged_recipients s \
         WHERE s.wallet_id = ?1 AND s.payer = ?2 AND s.label = ?3 ORDER BY s.rowid",
    )?
    .query_map(params![wallet_id.as_slice(), payer, label], |row| {
        Ok(StagedRow {
            identity_id: row.get(0)?,
            address: row.get(1)?,
            record_on_file: row.get(2)?,
        })
    })?
    .collect()
}

/// Stage `tip` for the spend `activity_id` of `id`, inside the transaction
/// that saves the spend's record.
pub(super) fn stage(
    tx: &Transaction<'_>,
    id: SubwalletId,
    activity_id: &[u8; 32],
    tip: &TipStage,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT OR REPLACE INTO shielded_tip_staged_recipients \
         (wallet_id, account_index, activity_id, payer, label, identity_id, address) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            id.wallet_id.as_slice(),
            id.account_index,
            activity_id.as_slice(),
            tip.payer.as_slice(),
            tip.label,
            tip.recipient.0.as_slice(),
            tip.recipient.1.as_slice(),
        ],
    )?;
    Ok(())
}

/// The spends of `wallet_id` with a staged recipient that is undecided and no
/// saved record left ([`StagedRow::record_on_file`]), by account and activity id.
pub(super) fn undecided(
    conn: &Connection,
    wallet_id: WalletId,
) -> rusqlite::Result<Vec<(u32, Vec<u8>)>> {
    conn.prepare(
        "SELECT s.account_index, s.activity_id FROM shielded_tip_staged_recipients s \
         WHERE s.wallet_id = ?1 AND NOT EXISTS (SELECT 1 FROM shielded_pending_spends p \
           WHERE p.wallet_id = s.wallet_id AND p.account_index = s.account_index \
           AND p.activity_id = s.activity_id) ORDER BY s.rowid",
    )?
    .query_map(params![wallet_id.as_slice()], |row| {
        Ok((row.get(0)?, row.get(1)?))
    })?
    .collect()
}

/// Decide the recipient staged for the spend `activity_id` of `id`, inside the
/// transaction that deletes the spend's record: an executed spend confirms it
/// and drops the staged rows of its name and payer up to its own (a tip staged
/// after it is another payment, decided by itself); a spend that cannot
/// execute drops its own staged row. A spend with no staged row is no tip.
pub(super) fn settle_spend(
    tx: &Transaction<'_>,
    id: SubwalletId,
    activity_id: &[u8; 32],
    executed: bool,
) -> rusqlite::Result<()> {
    let spend = params![
        id.wallet_id.as_slice(),
        id.account_index,
        activity_id.as_slice()
    ];
    if executed {
        tx.execute(
            "INSERT OR REPLACE INTO shielded_tip_recipients \
             (wallet_id, payer, label, identity_id, address) \
             SELECT wallet_id, payer, label, identity_id, address \
             FROM shielded_tip_staged_recipients \
             WHERE wallet_id = ?1 AND account_index = ?2 AND activity_id = ?3",
            spend,
        )?;
        tx.execute(
            "DELETE FROM shielded_tip_staged_recipients \
             WHERE (wallet_id, payer, label) IN (SELECT wallet_id, payer, label \
               FROM shielded_tip_staged_recipients \
               WHERE wallet_id = ?1 AND account_index = ?2 AND activity_id = ?3) \
             AND rowid <= (SELECT rowid FROM shielded_tip_staged_recipients \
               WHERE wallet_id = ?1 AND account_index = ?2 AND activity_id = ?3)",
            spend,
        )?;
    } else {
        tx.execute(
            "DELETE FROM shielded_tip_staged_recipients \
             WHERE wallet_id = ?1 AND account_index = ?2 AND activity_id = ?3",
            spend,
        )?;
    }
    Ok(())
}

/// Keep `recipient` as the one confirmed for `label` from `wallet_id` by
/// `payer`, replacing an earlier one, and drop the name's staged rows, in one
/// transaction.
pub(super) fn confirm(
    conn: &mut Connection,
    wallet_id: WalletId,
    payer: &[u8],
    label: &str,
    recipient: &ConfirmedTipRecipient,
) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    tx.execute(
        "INSERT OR REPLACE INTO shielded_tip_recipients \
         (wallet_id, payer, label, identity_id, address) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            wallet_id.as_slice(),
            payer,
            label,
            recipient.0.as_slice(),
            recipient.1.as_slice()
        ],
    )?;
    tx.execute(
        "DELETE FROM shielded_tip_staged_recipients \
         WHERE wallet_id = ?1 AND payer = ?2 AND label = ?3",
        params![wallet_id.as_slice(), payer, label],
    )?;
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
