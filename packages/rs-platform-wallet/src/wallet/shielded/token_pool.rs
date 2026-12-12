//! Per-token shielded pool storage, note scanning, reservation management, and spend preparation.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::process;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use dash_sdk::platform::shielded::try_decrypt_note;
use dash_sdk::platform::Fetch;
use dash_sdk::query_types::{
    ShieldedEncryptedNote, ShieldedEncryptedNotes, TokenShieldedEncryptedNotesQuery,
};
use dash_sdk::Sdk;
use dpp::data_contract::TokenContractPosition;
use dpp::prelude::Identifier;
use dpp::shielded::builder::SpendableNote;
use dpp::version::PlatformVersion;
use grovedb_commitment_tree::{
    Anchor, ClientMemoryCommitmentTree, CommitmentTreeError, MerklePath, Position, Retention,
};
use rusqlite::types::FromSql;
use rusqlite::{params, Connection, OptionalExtension, Params, Row, ToSql};
use sha2::{Digest, Sha256};
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use super::activity::{ShieldedActivityKind, ShieldedActivityStatus};
use super::file_store::FileBackedShieldedStore;
use super::keys::AccountViewingKeys;
use super::note_selection::{select_largest_first, GreedySelection};
use super::operations::{deserialize_note, record_activity_status_by_id};
use super::sql_helpers::{bytes32, ensure_columns, from_sql_u64, to_sql_u64};
use super::store::{ShieldedStore, SubwalletId};
use super::sync::{serialize_note, CHUNK_SIZE};
use super::token_pool_identity_spend::open_spend_markers;
use crate::error::PlatformWalletError;
use crate::util::lock_unpoisoned;
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::WalletId;

pub(super) type WalletResult<T> = Result<T, PlatformWalletError>;

/// A token pool a wallet watches and where its contract defines it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShieldedTokenPoolWatch {
    pub token_id: Identifier,
    pub data_contract_id: Identifier,
    pub token_contract_position: TokenContractPosition,
}

/// One account's locally scanned state in a watched token pool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShieldedTokenPoolBalance {
    pub watch: ShieldedTokenPoolWatch,
    pub account_index: u32,
    pub balance: u64,
    pub unspent_note_count: u32,
    pub reserved_balance: u64,
    pub scanned_note_count: Option<u64>,
    pub pool_note_count: Option<u64>,
    pub scanned_height: Option<u64>,
    pub last_error: Option<String>,
}

/// An owned note decrypted from a token shielded pool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenPoolNote {
    pub id: SubwalletId,
    pub token_id: Identifier,
    pub position: u64,
    pub cmx: [u8; 32],
    pub nullifier: [u8; 32],
    pub value: u64,
    pub note_data: Vec<u8>,
    pub block_height: u64,
    pub is_spent: bool,
    pub reserved_by: Option<[u8; 32]>,
}

/// Summary of one sync pass across all watched token pools.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TokenPoolSyncSummary {
    pub completed: BTreeSet<Identifier>,
    pub failed: BTreeMap<Identifier, String>,
    pub new_notes: usize,
    pub newly_spent: usize,
}

/// One verified chunk of encrypted notes from a token pool.
#[derive(Debug, Clone, Default)]
pub struct TokenPoolChunk {
    pub notes: Vec<ShieldedEncryptedNote>,
    pub total_count: u64,
    pub height: u64,
    pub protocol_version: u32,
}

/// Source of verified encrypted note chunks for token pool sync.
#[async_trait]
pub trait TokenPoolNoteSource: Send + Sync {
    async fn token_pool_chunk(
        &self,
        token_id: Identifier,
        start_index: u64,
        count: u32,
    ) -> Result<TokenPoolChunk, PlatformWalletError>;

    fn token_pool_chunk_capacity(&self) -> u32;
}

#[async_trait]
impl TokenPoolNoteSource for Sdk {
    async fn token_pool_chunk(
        &self,
        token_id: Identifier,
        start_index: u64,
        count: u32,
    ) -> Result<TokenPoolChunk, PlatformWalletError> {
        let q = TokenShieldedEncryptedNotesQuery {
            token_id,
            start_index,
            count,
        };
        let (notes, meta) = ShieldedEncryptedNotes::fetch_with_metadata(self, q, None)
            .await
            .map_err(|e| {
                let m = format!("reading the shielded pool of token {token_id} from note {start_index} failed: {e}");
                PlatformWalletError::ShieldedSyncFailed(m)
            })?;
        let (notes, total_count) = notes
            .map(|ShieldedEncryptedNotes { notes, total_count }| (notes, total_count))
            .unwrap_or_default();
        Ok(TokenPoolChunk {
            notes,
            total_count,
            height: meta.height,
            protocol_version: meta.protocol_version,
        })
    }

    fn token_pool_chunk_capacity(&self) -> u32 {
        let q = &self.version().drive_abci.query.shielded_queries;
        let cap = CHUNK_SIZE
            .saturating_mul(u64::from(q.max_query_chunks).max(1))
            .min(u64::from(u16::MAX) / CHUNK_SIZE * CHUNK_SIZE);
        u32::try_from(cap).unwrap_or(CHUNK_SIZE as u32)
    }
}

/// Access to the SQLite connection hosting the token pool tables.
pub trait TokenPoolConnection: Send + Sync {
    fn with_token_pool_conn<T>(
        &self,
        f: impl FnOnce(&mut Connection) -> Result<T, PlatformWalletError>,
    ) -> Result<T, PlatformWalletError>;
}

pub(super) async fn with_pool<S: TokenPoolConnection, T>(
    store: &RwLock<S>,
    f: impl FnOnce(&mut Connection) -> WalletResult<T>,
) -> WalletResult<T> {
    store.read().await.with_token_pool_conn(f)
}

pub(super) fn storage(ctx: &str) -> impl Fn(rusqlite::Error) -> PlatformWalletError + '_ {
    move |e| PlatformWalletError::ShieldedStoreError(format!("token pool {ctx}: {e}"))
}

pub(super) fn exec(c: &Connection, sql: &str, p: impl Params, ctx: &str) -> WalletResult<usize> {
    c.execute(sql, p).map_err(storage(ctx))
}

pub(super) fn read_rows<T>(
    c: &Connection,
    sql: &str,
    p: impl Params,
    ctx: &str,
    mut map: impl FnMut(&Row<'_>) -> WalletResult<T>,
) -> WalletResult<Vec<T>> {
    let mut stmt = c.prepare(sql).map_err(storage(ctx))?;
    let mut rows = stmt.query(p).map_err(storage(ctx))?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(storage(ctx))? {
        out.push(map(row)?);
    }
    Ok(out)
}

pub(super) fn col<T: FromSql>(r: &Row<'_>, i: usize, ctx: &str) -> WalletResult<T> {
    r.get(i).map_err(storage(ctx))
}

pub(super) fn col_b32(r: &Row<'_>, i: usize, w: &str) -> WalletResult<[u8; 32]> {
    bytes32(col(r, i, w)?, w)
}

pub(super) fn col_u64(r: &Row<'_>, i: usize, w: &str) -> WalletResult<u64> {
    from_sql_u64(col(r, i, w)?, w)
}

pub(super) fn col_opt_u64(r: &Row<'_>, i: usize, w: &str) -> WalletResult<Option<u64>> {
    col::<Option<i64>>(r, i, w)?
        .map(|v| from_sql_u64(v, w))
        .transpose()
}

fn exists_row(c: &Connection, sql: &str, p: impl Params, ctx: &str) -> WalletResult<bool> {
    c.query_row(sql, p, |_| Ok(()))
        .optional()
        .map(|r| r.is_some())
        .map_err(storage(ctx))
}

fn decode_note_value(bytes: &[u8]) -> WalletResult<u64> {
    <[u8; 8]>::try_from(bytes)
        .map(u64::from_le_bytes)
        .map_err(|_| {
            PlatformWalletError::ShieldedStoreError("token pool note value is not 8 bytes".into())
        })
}

/// Idempotently create all token pool tables, column migrations, and indexes.
pub(super) fn create_tables(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS shielded_token_pool_watches (
            wallet_id BLOB NOT NULL, token_id BLOB NOT NULL, data_contract_id BLOB NOT NULL,
            token_contract_position INTEGER NOT NULL, PRIMARY KEY (wallet_id, token_id));
        CREATE TABLE IF NOT EXISTS shielded_token_pool_scans (
            token_id BLOB NOT NULL PRIMARY KEY, pool_note_count INTEGER,
            scanned_height INTEGER, last_error TEXT);
        CREATE TABLE IF NOT EXISTS shielded_token_pool_watermarks (
            wallet_id BLOB NOT NULL, account_index INTEGER NOT NULL, token_id BLOB NOT NULL,
            scanned_through INTEGER NOT NULL, PRIMARY KEY (wallet_id, account_index, token_id));
        CREATE TABLE IF NOT EXISTS shielded_token_pool_leaves (
            token_id BLOB NOT NULL, position INTEGER NOT NULL, cmx BLOB NOT NULL,
            PRIMARY KEY (token_id, position));
        CREATE TABLE IF NOT EXISTS shielded_token_pool_notes (
            wallet_id BLOB NOT NULL, account_index INTEGER NOT NULL, token_id BLOB NOT NULL,
            position INTEGER NOT NULL, cmx BLOB NOT NULL, nullifier BLOB NOT NULL,
            value BLOB NOT NULL, note_data BLOB NOT NULL, block_height INTEGER NOT NULL,
            spent INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (wallet_id, account_index, token_id, nullifier));
        CREATE INDEX IF NOT EXISTS shielded_token_pool_notes_by_nullifier
            ON shielded_token_pool_notes (token_id, nullifier);
        CREATE TABLE IF NOT EXISTS shielded_token_pool_sweep (
            id INTEGER NOT NULL PRIMARY KEY CHECK (id = 0), credit_height INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS shielded_token_pool_deposits (
            wallet_id BLOB NOT NULL, token_id BLOB NOT NULL, identity_id BLOB NOT NULL,
            cmx BLOB NOT NULL, nonce INTEGER NOT NULL, consumed_height INTEGER,
            PRIMARY KEY (wallet_id, token_id, identity_id, cmx));
        CREATE TABLE IF NOT EXISTS shielded_token_pool_identity_spends (
            wallet_id BLOB NOT NULL, account_index INTEGER NOT NULL, token_id BLOB NOT NULL,
            marker BLOB NOT NULL, identity_id BLOB NOT NULL, data_contract_id BLOB NOT NULL,
            nonce INTEGER NOT NULL, anchor BLOB NOT NULL, anchor_height INTEGER NOT NULL,
            transition BLOB NOT NULL, consumed_height INTEGER, anchor_gone_height INTEGER,
            rebroadcasts INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (wallet_id, account_index, token_id, marker));",
    )?;
    let scan_cols = [("scanned_protocol_version", "INTEGER")];
    let note_cols = [
        ("reserved_by", "BLOB"),
        ("signed_bound", "INTEGER NOT NULL DEFAULT 0"),
        ("record_saved", "INTEGER NOT NULL DEFAULT 0"),
        ("fee_anchor_pruned", "INTEGER NOT NULL DEFAULT 0"),
    ];
    ensure_columns(conn, "shielded_token_pool_scans", &scan_cols)?;
    ensure_columns(conn, "shielded_token_pool_notes", &note_cols)?;
    let idx = "CREATE INDEX IF NOT EXISTS shielded_token_pool_notes_by_reservation \
               ON shielded_token_pool_notes (wallet_id, account_index, reserved_by) \
               WHERE reserved_by IS NOT NULL";
    conn.execute(idx, [])?;
    Ok(())
}

/// Idempotently record that `wallet_id` watches `watch`.
pub(super) fn insert_watch(
    c: &Connection,
    wid: WalletId,
    w: &ShieldedTokenPoolWatch,
) -> WalletResult<()> {
    let sql = "INSERT OR REPLACE INTO shielded_token_pool_watches \
               (wallet_id,token_id,data_contract_id,token_contract_position) VALUES (?1,?2,?3,?4)";
    let (wb, tb, cb) = (
        wid.as_slice(),
        w.token_id.as_slice(),
        w.data_contract_id.as_slice(),
    );
    exec(
        c,
        sql,
        params![wb, tb, cb, w.token_contract_position],
        "watch",
    )?;
    Ok(())
}

fn delete_tables(
    c: &Connection,
    tables: &[&str],
    clause: &str,
    p: &[&dyn ToSql],
) -> rusqlite::Result<()> {
    for t in tables {
        c.execute(&format!("DELETE FROM {t}{clause}"), p)?;
    }
    Ok(())
}

fn drop_unwatched_pools(c: &Connection) -> rusqlite::Result<()> {
    let t = ["shielded_token_pool_scans", "shielded_token_pool_leaves"];
    let w = " WHERE token_id NOT IN (SELECT token_id FROM shielded_token_pool_watches)";
    delete_tables(c, &t, w, &[])
}

fn purge_tables(
    c: &mut Connection,
    t: &[&str],
    w: &str,
    p: &[&dyn ToSql],
    drop: bool,
) -> rusqlite::Result<()> {
    let tx = c.transaction()?;
    delete_tables(&tx, t, w, p)?;
    if drop {
        drop_unwatched_pools(&tx)?;
    }
    tx.commit()
}

/// Stop `wallet_id` watching `token_id`, refusing while any note in that pool is reserved.
pub(super) fn remove_watch(
    c: &mut Connection,
    wid: WalletId,
    token_id: Identifier,
) -> WalletResult<()> {
    let tx = c.transaction().map_err(storage("unwatch"))?;
    if has_held_notes(&tx, wid, token_id)? {
        return Err(PlatformWalletError::TokenShieldedPoolSpendPending { token_id });
    }
    let t = [
        "shielded_token_pool_watches",
        "shielded_token_pool_watermarks",
        "shielded_token_pool_notes",
    ];
    let p = params![wid.as_slice(), token_id.as_slice()];
    delete_tables(&tx, &t, " WHERE wallet_id=?1 AND token_id=?2", p).map_err(storage("unwatch"))?;
    drop_unwatched_pools(&tx).map_err(storage("drop unwatched pools"))?;
    tx.commit().map_err(storage("unwatch"))
}

/// Drop all token pool state belonging to `wallet_id`, and any pools left unwatched.
pub(super) fn purge_wallet(c: &mut Connection, wid: WalletId) -> rusqlite::Result<()> {
    let t = [
        "shielded_token_pool_watches",
        "shielded_token_pool_watermarks",
        "shielded_token_pool_notes",
        "shielded_token_pool_deposits",
        "shielded_token_pool_identity_spends",
    ];
    purge_tables(c, &t, " WHERE wallet_id=?1", params![wid.as_slice()], true)
}

/// Drop one subwallet's token notes, watermarks, and identity spend records (keeping watches).
pub(super) fn purge_subwallet(c: &mut Connection, id: SubwalletId) -> rusqlite::Result<()> {
    let t = [
        "shielded_token_pool_watermarks",
        "shielded_token_pool_notes",
        "shielded_token_pool_identity_spends",
    ];
    let p = params![id.wallet_id.as_slice(), id.account_index];
    purge_tables(c, &t, " WHERE wallet_id=?1 AND account_index=?2", p, false)
}

/// Drop all token pool scan/note/spend state on a Clear while preserving watches and deposits.
pub(super) fn purge_all(c: &mut Connection) -> rusqlite::Result<()> {
    let t = [
        "shielded_token_pool_scans",
        "shielded_token_pool_watermarks",
        "shielded_token_pool_leaves",
        "shielded_token_pool_notes",
        "shielded_token_pool_identity_spends",
        "shielded_token_pool_sweep",
    ];
    purge_tables(c, &t, "", &[], false)
}

/// All watches grouped by wallet.
pub(super) fn watches(
    c: &Connection,
) -> WalletResult<BTreeMap<WalletId, Vec<ShieldedTokenPoolWatch>>> {
    let sql = "SELECT wallet_id,token_id,data_contract_id,token_contract_position \
               FROM shielded_token_pool_watches ORDER BY wallet_id, token_id";
    let rows = read_rows(c, sql, [], "read watches", |r| {
        let watch = ShieldedTokenPoolWatch {
            token_id: Identifier::from(col_b32(r, 1, "token id")?),
            data_contract_id: Identifier::from(col_b32(r, 2, "contract id")?),
            token_contract_position: col(r, 3, "position")?,
        };
        Ok((col_b32(r, 0, "wallet id")?, watch))
    })?;
    let mut out: BTreeMap<WalletId, Vec<ShieldedTokenPoolWatch>> = BTreeMap::new();
    for (wid, w) in rows {
        out.entry(wid).or_default().push(w);
    }
    Ok(out)
}

/// Contiguous note count checked for `(id, token_id)`, or `None` before first scan.
pub(super) fn watermark(
    c: &Connection,
    id: SubwalletId,
    tid: Identifier,
) -> WalletResult<Option<u64>> {
    let sql = "SELECT scanned_through FROM shielded_token_pool_watermarks \
               WHERE wallet_id=?1 AND account_index=?2 AND token_id=?3";
    let p = params![id.wallet_id.as_slice(), id.account_index, tid.as_slice()];
    let raw = c
        .query_row(sql, p, |r| r.get::<_, i64>(0))
        .optional()
        .map_err(storage("read watermark"))?;
    raw.map(|v| from_sql_u64(v, "watermark")).transpose()
}

#[cfg(test)]
pub(crate) fn notes(
    c: &Connection,
    id: SubwalletId,
    tid: Identifier,
) -> WalletResult<Vec<TokenPoolNote>> {
    notes_where(c, id, tid, "")
}

fn spendable_notes(
    c: &Connection,
    id: SubwalletId,
    tid: Identifier,
) -> WalletResult<Vec<TokenPoolNote>> {
    notes_where(c, id, tid, " AND spent = 0 AND reserved_by IS NULL")
}

fn notes_where(
    c: &Connection,
    id: SubwalletId,
    token_id: Identifier,
    filter: &'static str,
) -> WalletResult<Vec<TokenPoolNote>> {
    let sql = format!(
        "SELECT position,cmx,nullifier,value,note_data,block_height,spent,reserved_by \
         FROM shielded_token_pool_notes \
         WHERE wallet_id=?1 AND account_index=?2 AND token_id=?3{filter} ORDER BY position"
    );
    let p = params![
        id.wallet_id.as_slice(),
        id.account_index,
        token_id.as_slice()
    ];
    read_rows(c, &sql, p, "read notes", |r| {
        let val: Vec<u8> = col(r, 3, "note value")?;
        let res: Option<Vec<u8>> = col(r, 7, "reservation")?;
        Ok(TokenPoolNote {
            id,
            token_id,
            position: col_u64(r, 0, "note position")?,
            cmx: col_b32(r, 1, "note commitment")?,
            nullifier: col_b32(r, 2, "nullifier")?,
            value: decode_note_value(&val)?,
            note_data: col(r, 4, "note data")?,
            block_height: col_u64(r, 5, "note height")?,
            is_spent: col::<i64>(r, 6, "spent")? != 0,
            reserved_by: res.map(|m| bytes32(m, "reservation")).transpose()?,
        })
    })
}

fn unspent_values(
    c: &Connection,
    id: SubwalletId,
    tid: Identifier,
) -> WalletResult<Vec<(u64, bool)>> {
    let sql = "SELECT value, reserved_by IS NOT NULL FROM shielded_token_pool_notes \
               WHERE wallet_id=?1 AND account_index=?2 AND token_id=?3 AND spent=0";
    let p = params![id.wallet_id.as_slice(), id.account_index, tid.as_slice()];
    read_rows(c, sql, p, "read note values", |r| {
        let val: Vec<u8> = col(r, 0, "note value")?;
        Ok((decode_note_value(&val)?, col(r, 1, "reserved")?))
    })
}

#[derive(Default)]
struct ScanState {
    pool_note_count: Option<u64>,
    scanned_height: Option<u64>,
    last_error: Option<String>,
}

fn scan_state(c: &Connection, tid: Identifier) -> WalletResult<ScanState> {
    let sql = "SELECT pool_note_count,scanned_height,last_error FROM shielded_token_pool_scans WHERE token_id=?1";
    let row = c
        .query_row(sql, params![tid.as_slice()], |r| {
            Ok((
                r.get::<_, Option<i64>>(0)?,
                r.get::<_, Option<i64>>(1)?,
                r.get(2)?,
            ))
        })
        .optional()
        .map_err(storage("read scan state"))?;
    let Some((cnt, h, last_error)) = row else {
        return Ok(ScanState::default());
    };
    Ok(ScanState {
        pool_note_count: cnt
            .map(|v| from_sql_u64(v, "pool note count"))
            .transpose()?,
        scanned_height: h.map(|v| from_sql_u64(v, "scan height")).transpose()?,
        last_error,
    })
}

fn record_scan_error(c: &Connection, tid: Identifier, err: &str) -> WalletResult<()> {
    let sql = "INSERT INTO shielded_token_pool_scans (token_id,last_error) VALUES (?1,?2) \
               ON CONFLICT(token_id) DO UPDATE SET last_error=excluded.last_error";
    exec(c, sql, params![tid.as_slice(), err], "record scan error")?;
    Ok(())
}

/// Balances for `accounts` of `wallet_id` across every pool the wallet watches.
pub(super) fn balances(
    c: &Connection,
    wid: WalletId,
    accounts: &[u32],
) -> WalletResult<Vec<ShieldedTokenPoolBalance>> {
    let watched = watches(c)?.remove(&wid).unwrap_or_default();
    let mut out = Vec::with_capacity(watched.len() * accounts.len());
    for watch in watched {
        let st = scan_state(c, watch.token_id)?;
        for &account_index in accounts {
            let id = SubwalletId::new(wid, account_index);
            let (mut balance, mut unspent_note_count, mut reserved_balance) = (0u64, 0u32, 0u64);
            let ov = || {
                let m = format!(
                    "the notes of account {account_index} in the pool of token {} add up past u64",
                    watch.token_id
                );
                PlatformWalletError::ShieldedStoreError(m)
            };
            for (val, res) in unspent_values(c, id, watch.token_id)? {
                if res {
                    reserved_balance = reserved_balance.checked_add(val).ok_or_else(ov)?;
                } else {
                    balance = balance.checked_add(val).ok_or_else(ov)?;
                    unspent_note_count = unspent_note_count.saturating_add(1);
                }
            }
            out.push(ShieldedTokenPoolBalance {
                watch,
                account_index,
                balance,
                unspent_note_count,
                reserved_balance,
                scanned_note_count: watermark(c, id, watch.token_id)?,
                pool_note_count: st.pool_note_count,
                scanned_height: st.scanned_height,
                last_error: st.last_error.clone(),
            });
        }
    }
    Ok(out)
}

static IN_FLIGHT: Mutex<BTreeSet<[u8; 32]>> = Mutex::new(BTreeSet::new());

fn in_flight() -> MutexGuard<'static, BTreeSet<[u8; 32]>> {
    lock_unpoisoned(&IN_FLIGHT)
}

const CLEAR_RES: &str = "reserved_by=NULL, signed_bound=0, record_saved=0, fee_anchor_pruned=0";

/// Guard for notes reserved by one in-flight spend; clears its in-flight mark on drop.
#[derive(Debug)]
pub(crate) struct TokenNoteReservation {
    marker: [u8; 32],
}

impl TokenNoteReservation {
    pub(crate) fn marker(&self) -> [u8; 32] {
        self.marker
    }

    pub(crate) fn rekey<S: TokenPoolConnection>(
        &mut self,
        store: &S,
        activity_id: [u8; 32],
        signed_bound: bool,
    ) -> WalletResult<()> {
        store.with_token_pool_conn(|c| {
            let sql = "UPDATE shielded_token_pool_notes SET reserved_by=?1, signed_bound=?3 WHERE reserved_by=?2";
            let p = params![activity_id.as_slice(), self.marker.as_slice(), signed_bound];
            exec(c, sql, p, "rekey reservation")?;
            let mut held = in_flight();
            held.insert(activity_id);
            held.remove(&self.marker);
            Ok(())
        })?;
        self.marker = activity_id;
        Ok(())
    }

    pub(crate) fn release<S: TokenPoolConnection>(self, store: &S) {
        let sql = format!("UPDATE shielded_token_pool_notes SET {CLEAR_RES} WHERE reserved_by=?1");
        let res = store
            .with_token_pool_conn(|c| exec(c, &sql, params![self.marker.as_slice()], "release"));
        if let Err(e) = res {
            warn!(error = %e, "releasing token notes failed; the next sync releases them");
        }
    }
}

impl Drop for TokenNoteReservation {
    fn drop(&mut self) {
        in_flight().remove(&self.marker);
    }
}

fn new_reservation_marker() -> [u8; 32] {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut h = Sha256::new();
    h.update(b"token note reservation");
    h.update(process::id().to_le_bytes());
    let ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    h.update(ns.to_le_bytes());
    h.update(NEXT.fetch_add(1, Ordering::Relaxed).to_le_bytes());
    h.finalize().into()
}

/// Reserve `id`'s largest free notes covering `amount` (at most `max_notes`).
pub(crate) fn reserve_token_notes<S: TokenPoolConnection>(
    store: &S,
    id: SubwalletId,
    token_id: Identifier,
    amount: u64,
    max_notes: usize,
) -> WalletResult<(Vec<TokenPoolNote>, TokenNoteReservation)> {
    store.with_token_pool_conn(|c| {
        let selected = select_token_notes(c, id, token_id, amount, max_notes)?;
        let marker = new_reservation_marker();
        let tx = c.transaction().map_err(storage("reserve"))?;
        let (mk, w, a, t) = (
            marker.as_slice(),
            id.wallet_id.as_slice(),
            id.account_index,
            token_id.as_slice(),
        );
        let sql = "UPDATE shielded_token_pool_notes \
                   SET reserved_by=?1, signed_bound=0, record_saved=0, fee_anchor_pruned=0 \
                   WHERE wallet_id=?2 AND account_index=?3 AND token_id=?4 AND nullifier=?5";
        for n in &selected {
            let p = params![mk, w, a, t, n.nullifier.as_slice()];
            exec(&tx, sql, p, "reserve")?;
        }
        tx.commit().map_err(storage("reserve"))?;
        in_flight().insert(marker);
        let reserved = selected
            .into_iter()
            .map(|n| TokenPoolNote {
                reserved_by: Some(marker),
                ..n
            })
            .collect();
        Ok((reserved, TokenNoteReservation { marker }))
    })
}

/// Select the largest unspent, unreserved notes covering `amount` (at most `max_notes`).
pub(crate) fn select_token_notes(
    c: &Connection,
    id: SubwalletId,
    token_id: Identifier,
    amount: u64,
    max_notes: usize,
) -> WalletResult<Vec<TokenPoolNote>> {
    let free = spendable_notes(c, id, token_id)?;
    let short = |available| PlatformWalletError::TokenShieldedInsufficientBalance {
        token_id,
        available,
        required: amount,
    };
    if free.is_empty() || amount == 0 {
        return Err(short(
            free.iter().fold(0u64, |acc, n| acc.saturating_add(n.value)),
        ));
    }
    match select_largest_first(free, |n| n.value, |n| n.position, |_| Ok((amount, ())))? {
        GreedySelection::Selected(notes, ..) if notes.len() > max_notes => {
            Err(PlatformWalletError::ShieldedTooManyNotes {
                required_notes: notes.len(),
                max_notes,
            })
        }
        GreedySelection::Selected(notes, ..) => Ok(notes),
        GreedySelection::Insufficient(available, _) => Err(short(available)),
    }
}

/// An orphaned token note reservation reported by [`orphaned_reservations`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct OrphanedReservation {
    pub id: SubwalletId,
    pub marker: [u8; 32],
    pub fee_anchor_pruned: bool,
    pub record_saved: bool,
    pub signed_bound: bool,
    pub any_spent: bool,
    pub all_spent: bool,
    pub scanned_protocol_version: Option<u32>,
}

/// Monotonically raise and return the credit-scan floor height a token pool scan must reach.
pub(crate) fn raise_sweep_height(c: &Connection, credit_height: u64) -> WalletResult<u64> {
    let h = to_sql_u64(credit_height, "credit scan height")?;
    let sql = "INSERT INTO shielded_token_pool_sweep (id,credit_height) VALUES (0,?1) \
               ON CONFLICT(id) DO UPDATE SET credit_height=MAX(credit_height, excluded.credit_height)";
    exec(c, sql, params![h], "raise sweep height")?;
    let read = "SELECT credit_height FROM shielded_token_pool_sweep WHERE id=0";
    let height: i64 = c
        .query_row(read, [], |r| r.get(0))
        .map_err(storage("read sweep height"))?;
    from_sql_u64(height, "sweep height")
}

/// Orphaned reservations of `owners` in `scanned` pools reaching `scanned_from`.
pub(crate) fn orphaned_reservations(
    c: &Connection,
    owners: &BTreeSet<SubwalletId>,
    scanned: &BTreeSet<Identifier>,
    scanned_from: u64,
    live_records: &BTreeSet<[u8; 32]>,
) -> WalletResult<BTreeSet<OrphanedReservation>> {
    let active = in_flight().clone();
    let sql = "SELECT n.wallet_id, n.account_index, n.token_id, n.reserved_by, \
               MAX(n.signed_bound), MAX(n.record_saved), MAX(n.fee_anchor_pruned), \
               MAX(n.spent), MIN(n.spent), s.scanned_height, s.scanned_protocol_version \
               FROM shielded_token_pool_notes n \
               LEFT JOIN shielded_token_pool_scans s ON s.token_id=n.token_id \
               WHERE n.reserved_by IS NOT NULL \
               GROUP BY n.wallet_id, n.account_index, n.token_id, n.reserved_by";
    let rows = read_rows(c, sql, [], "read reservations", |r| {
        let id = SubwalletId::new(col_b32(r, 0, "wallet id")?, col(r, 1, "account")?);
        let tid = Identifier::from(col_b32(r, 2, "token id")?);
        let o = OrphanedReservation {
            id,
            marker: col_b32(r, 3, "reservation")?,
            signed_bound: col::<i64>(r, 4, "signed_bound")? != 0,
            record_saved: col::<i64>(r, 5, "record_saved")? != 0,
            fee_anchor_pruned: col::<i64>(r, 6, "fee_anchor_pruned")? != 0,
            any_spent: col::<i64>(r, 7, "any_spent")? != 0,
            all_spent: col::<i64>(r, 8, "all_spent")? != 0,
            scanned_protocol_version: col(r, 10, "scan version")?,
        };
        Ok((tid, col::<Option<i64>>(r, 9, "scan height")?, o))
    })?;
    Ok(rows
        .into_iter()
        .filter(|(tid, sh, o)| {
            owners.contains(&o.id)
                && scanned.contains(tid)
                && sh
                    .and_then(|h| u64::try_from(h).ok())
                    .is_some_and(|h| h >= scanned_from)
                && !active.contains(&o.marker)
                && !live_records.contains(&o.marker)
        })
        .map(|(_, _, o)| o)
        .collect())
}

/// Mark that the credit pool pruned the fee-bundle anchor of `activity_id`.
pub(crate) fn mark_fee_anchor_pruned(
    c: &Connection,
    id: SubwalletId,
    aid: &[u8; 32],
) -> WalletResult<()> {
    let sql = "UPDATE shielded_token_pool_notes SET fee_anchor_pruned=1 \
               WHERE wallet_id=?1 AND account_index=?2 AND reserved_by=?3";
    let p = params![id.wallet_id.as_slice(), id.account_index, aid.as_slice()];
    exec(c, sql, p, "mark fee anchor pruned")?;
    Ok(())
}

/// Atomically release all reservations in `releases`.
pub(crate) fn release_reservations<'a>(
    c: &Connection,
    releases: impl IntoIterator<Item = &'a OrphanedReservation>,
) -> WalletResult<()> {
    let tx = c
        .unchecked_transaction()
        .map_err(storage("begin release"))?;
    let sql = format!(
        "UPDATE shielded_token_pool_notes SET {CLEAR_RES} \
         WHERE wallet_id=?1 AND account_index=?2 AND reserved_by=?3"
    );
    for r in releases {
        let p = params![
            r.id.wallet_id.as_slice(),
            r.id.account_index,
            r.marker.as_slice()
        ];
        exec(&tx, &sql, p, "release reservation")?;
    }
    tx.commit().map_err(storage("commit release"))
}

/// Whether `kind` is a credit-paid token pool spend moving tokens out of the wallet.
pub(crate) fn is_token_pool_spend(kind: &ShieldedActivityKind) -> bool {
    matches!(
        kind,
        ShieldedActivityKind::TokenShieldedTransfer | ShieldedActivityKind::TokenUnshield { .. }
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OrphanedHoldSettlement {
    fail_row: bool,
    release: bool,
}

fn settle_orphaned_token_hold(o: &OrphanedReservation) -> OrphanedHoldSettlement {
    let (fail_row, release) = if !o.record_saved || (o.any_spent && !o.all_spent) {
        (true, true)
    } else if o.signed_bound {
        (o.fee_anchor_pruned || !o.any_spent, true)
    } else if o.any_spent {
        (false, true)
    } else {
        let binds = o
            .scanned_protocol_version
            .and_then(|v| PlatformVersion::get(v).ok())
            .is_some_and(|v| v.dpp.methods.token_pool_paid_fee_binding.is_some());
        (binds, binds)
    };
    OrphanedHoldSettlement { fail_row, release }
}

/// Fail settled pending rows and release orphaned token reservations whose spends can no
/// longer execute (failing rows first so an interruption stays safe).
pub(crate) async fn release_orphaned_token_reservations(
    store: &Arc<RwLock<FileBackedShieldedStore>>,
    persisters: &BTreeMap<WalletId, WalletPersister>,
    subwallets: &[(SubwalletId, AccountViewingKeys)],
    scanned: &BTreeSet<Identifier>,
    scanned_from: Option<u64>,
) {
    let Some(from) = scanned_from else { return };
    let Ok(floor) = with_pool(store, |c| raise_sweep_height(c, from))
        .await
        .map_err(
            |e| warn!(error = %e, "token note reservations kept: the sweep height was not kept"),
        )
    else {
        return;
    };
    if scanned.is_empty() {
        return;
    }
    let (orphaned, pending_rows) = {
        let g = store.read().await;
        let (mut owners, mut live) = (BTreeSet::new(), BTreeSet::new());
        for (id, _) in subwallets {
            if g.has_unloaded_note_spends(id.wallet_id) {
                continue;
            }
            let Ok(recs) = g.pending_redrives(*id).map_err(
                |e| warn!(error = %e, "token note reservations kept: a saved record does not read"),
            ) else {
                return;
            };
            live.extend(recs.into_iter().map(|r| r.activity_id));
            owners.insert(*id);
        }
        let Ok(orphaned) = g
            .with_token_pool_conn(|c| {
                live.extend(open_spend_markers(c)?);
                orphaned_reservations(c, &owners, scanned, floor, &live)
            })
            .map_err(|e| warn!(error = %e, "reading orphaned token note reservations failed"))
        else {
            return;
        };
        let rows: Vec<_> = orphaned
            .iter()
            .filter(|o| {
                settle_orphaned_token_hold(o).fail_row
                    && g.get_activity_by_entry_id(o.id, &o.marker)
                        .ok()
                        .flatten()
                        .is_some_and(|e| {
                            is_token_pool_spend(&e.kind)
                                && e.status == ShieldedActivityStatus::Pending
                        })
            })
            .map(|o| (o.id, o.marker))
            .collect();
        (orphaned, rows)
    };
    if orphaned.is_empty() {
        return;
    }
    for (id, eid) in &pending_rows {
        let p = persisters.get(&id.wallet_id);
        record_activity_status_by_id(
            store,
            p,
            id.wallet_id,
            *id,
            eid,
            ShieldedActivityStatus::Failed,
        )
        .await;
    }
    let rel: Vec<_> = orphaned
        .iter()
        .filter(|o| settle_orphaned_token_hold(o).release)
        .collect();
    if rel.is_empty() {
        return;
    }
    match with_pool(store, |c| release_reservations(c, rel.iter().copied())).await {
        Ok(()) => info!(
            spends = rel.len(),
            "released the token notes of token pool spends that cannot execute"
        ),
        Err(e) => warn!(error = %e, "releasing orphaned token note reservations failed"),
    }
}

fn has_held_notes(c: &Connection, wid: WalletId, tid: Identifier) -> WalletResult<bool> {
    let sql = "SELECT 1 FROM shielded_token_pool_notes WHERE wallet_id=?1 AND token_id=?2 AND reserved_by IS NOT NULL LIMIT 1";
    exists_row(
        c,
        sql,
        params![wid.as_slice(), tid.as_slice()],
        "read held notes",
    )
}

/// Build Merkle paths for `selected` over the contiguous leaf prefix stored for `token_id`.
pub(crate) fn spend_paths(
    c: &Connection,
    token_id: Identifier,
    selected: &[TokenPoolNote],
) -> WalletResult<(Vec<(u64, MerklePath)>, Anchor)> {
    let positions: BTreeSet<u64> = selected.iter().map(|n| n.position).collect();
    let sql =
        "SELECT position,cmx FROM shielded_token_pool_leaves WHERE token_id=?1 ORDER BY position";
    let rows = read_rows(c, sql, params![token_id.as_slice()], "read leaves", |r| {
        Ok((col_u64(r, 0, "leaf position")?, col_b32(r, 1, "leaf")?))
    })?;
    let built = |e: CommitmentTreeError| {
        let m = format!("the tree of the shielded pool of token {token_id} does not build: {e}");
        PlatformWalletError::ShieldedStoreError(m)
    };
    let (mut tree, mut next) = (ClientMemoryCommitmentTree::new(1), 0u64);
    for (pos, cmx) in rows {
        if pos != next {
            break;
        }
        let ret = if positions.contains(&next) {
            Retention::Marked
        } else {
            Retention::Ephemeral
        };
        tree.append(cmx, ret).map_err(built)?;
        next += 1;
    }
    tree.checkpoint(1).map_err(built)?;
    let anchor = tree.anchor().map_err(built)?;
    let mut paths = Vec::with_capacity(selected.len());
    for note in selected {
        let path = (note.position < next)
            .then(|| tree.witness(Position::from(note.position), 0))
            .transpose()
            .map_err(built)?
            .flatten()
            .ok_or_else(|| {
                PlatformWalletError::ShieldedMerkleWitnessUnavailable(format!(
                    "note {} of the shielded pool of token {token_id} is past the leaves kept; \
                     sync the shielded pools first (a gap before the point the token scan \
                     resumes from needs a scan that starts at or before it; a shielded Clear \
                     restarts the scan from position 0)",
                    note.position
                ))
            })?;
        paths.push((note.position, path));
    }
    Ok((paths, anchor))
}

/// Refuse an anchor absent from the pool's recorded anchor set.
pub(super) fn ensure_token_anchor_recorded(
    token_id: Identifier,
    anchor: &Anchor,
    token_anchors: &HashSet<[u8; 32]>,
) -> WalletResult<()> {
    if token_anchors.contains(&anchor.to_bytes()) {
        return Ok(());
    }
    Err(PlatformWalletError::ShieldedNoRecordedAnchor(format!(
        "the shielded pool of token {token_id} does not record the root of the notes this \
         wallet scanned; sync the shielded pools and retry"
    )))
}

/// Witness `notes` against `token_id`'s leaves, verify `anchor` is in `token_anchors`,
/// and deserialize each note into a [`SpendableNote`].
pub(crate) async fn prepare_token_spends<S: TokenPoolConnection>(
    store: &RwLock<S>,
    token_id: Identifier,
    notes: &[TokenPoolNote],
    token_anchors: &HashSet<[u8; 32]>,
) -> Result<(Vec<SpendableNote>, Anchor), PlatformWalletError> {
    let (paths, anchor) = with_pool(store, |c| spend_paths(c, token_id, notes)).await?;
    ensure_token_anchor_recorded(token_id, &anchor, token_anchors)?;
    let spends = notes
        .iter()
        .zip(paths)
        .map(|(n, (_, merkle_path))| {
            deserialize_note(&n.note_data)
                .map(|note| SpendableNote { note, merkle_path })
                .ok_or_else(|| {
                    let m = format!(
                        "the token note at position {} does not deserialize",
                        n.position
                    );
                    PlatformWalletError::ShieldedBuildError(m)
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok((spends, anchor))
}

#[cfg(test)]
pub(crate) fn insert_note_for_test(c: &Connection, n: &TokenPoolNote) -> WalletResult<()> {
    let sql = "INSERT INTO shielded_token_pool_notes \
               (wallet_id,account_index,token_id,position,cmx,nullifier,value,note_data,block_height,spent,reserved_by) \
               VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)";
    let (pos, h) = (
        to_sql_u64(n.position, "position")?,
        to_sql_u64(n.block_height, "height")?,
    );
    let (val, res) = (n.value.to_le_bytes(), n.reserved_by.map(|m| m.to_vec()));
    let (w, t, cmx, nf) = (
        n.id.wallet_id.as_slice(),
        n.token_id.as_slice(),
        n.cmx.as_slice(),
        n.nullifier.as_slice(),
    );
    let p = params![
        w,
        n.id.account_index,
        t,
        pos,
        cmx,
        nf,
        val.as_slice(),
        n.note_data,
        h,
        i64::from(n.is_spent),
        res
    ];
    exec(c, sql, p, "insert note")?;
    Ok(())
}

struct PoolScanner<'a> {
    token_id: Identifier,
    accounts: Vec<(SubwalletId, &'a AccountViewingKeys, Option<u64>)>,
}

#[derive(Default)]
struct ChunkOutcome {
    new_notes: usize,
    newly_spent: usize,
    stopped: bool,
    covered: bool,
}

fn is_watched(c: &Connection, wid: WalletId, tid: Identifier) -> WalletResult<bool> {
    let sql = "SELECT 1 FROM shielded_token_pool_watches WHERE wallet_id=?1 AND token_id=?2";
    exists_row(
        c,
        sql,
        params![wid.as_slice(), tid.as_slice()],
        "read watch",
    )
}

fn apply_chunk(
    conn: &mut Connection,
    scanner: &mut PoolScanner<'_>,
    start_index: u64,
    chunk: &TokenPoolChunk,
) -> WalletResult<ChunkOutcome> {
    let token = scanner.token_id;
    let tok = token.as_slice();
    let end = start_index
        .checked_add(chunk.notes.len() as u64)
        .ok_or_else(|| {
            let m = format!("the shielded pool of token {token} runs past u64 positions");
            PlatformWalletError::ShieldedSyncFailed(m)
        })?;
    let h = to_sql_u64(chunk.height, "scan height")?;
    let mut out = ChunkOutcome::default();
    let tx = conn.transaction().map_err(storage("begin chunk"))?;
    let mut still = Vec::with_capacity(scanner.accounts.len());
    for a in scanner.accounts.drain(..) {
        if is_watched(&tx, a.0.wallet_id, token)? && watermark(&tx, a.0, token)? == a.2 {
            still.push(a);
        }
    }
    scanner.accounts = still;
    if scanner.accounts.is_empty() {
        out.stopped = true;
        return Ok(out);
    }
    let lsql = "INSERT OR IGNORE INTO shielded_token_pool_leaves (token_id,position,cmx) VALUES (?1,?2,?3)";
    let nsql = "INSERT OR IGNORE INTO shielded_token_pool_notes \
                (wallet_id,account_index,token_id,position,cmx,nullifier,value,note_data,block_height) \
                VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)";
    for (offset, raw) in chunk.notes.iter().enumerate() {
        let pos = start_index + offset as u64;
        let cmx = <[u8; 32]>::try_from(raw.cmx.as_slice()).map_err(|_| {
            let m = format!(
                "note {pos} of the shielded pool of token {token} has a {}-byte commitment",
                raw.cmx.len()
            );
            PlatformWalletError::ShieldedSyncFailed(m)
        })?;
        let ps = to_sql_u64(pos, "leaf position")?;
        exec(&tx, lsql, params![tok, ps, cmx.as_slice()], "keep leaf")?;
        for (id, views, wm) in &scanner.accounts {
            if pos < wm.unwrap_or(0) {
                continue;
            }
            let Some((note, _)) = try_decrypt_note(&views.prepared_ivk, raw) else {
                continue;
            };
            let nf = note.nullifier(&views.full_viewing_key).to_bytes();
            let val = note.value().inner().to_le_bytes();
            let (w, a, data) = (
                id.wallet_id.as_slice(),
                id.account_index,
                serialize_note(&note),
            );
            let p = params![
                w,
                a,
                tok,
                ps,
                cmx.as_slice(),
                nf.as_slice(),
                val.as_slice(),
                data,
                h
            ];
            if exec(&tx, nsql, p, "save note")? > 0 {
                debug!(wallet_id = %hex::encode(id.wallet_id), account = a, token = %token, position = pos, "token pool note decrypted");
                out.new_notes += 1;
            }
        }
    }
    let sp_sql = "UPDATE shielded_token_pool_notes SET spent=1 WHERE token_id=?1 AND nullifier=?2 AND spent=0";
    for raw in &chunk.notes {
        out.newly_spent += exec(
            &tx,
            sp_sql,
            params![tok, raw.nullifier.as_slice()],
            "mark spent",
        )?;
    }
    let es = to_sql_u64(end, "watermark")?;
    let wm_sql = "INSERT INTO shielded_token_pool_watermarks (wallet_id,account_index,token_id,scanned_through) \
                  VALUES (?1,?2,?3,?4) ON CONFLICT(wallet_id,account_index,token_id) \
                  DO UPDATE SET scanned_through=MAX(scanned_through, excluded.scanned_through)";
    for (id, _, wm) in &mut scanner.accounts {
        let p = params![id.wallet_id.as_slice(), id.account_index, tok, es];
        exec(&tx, wm_sql, p, "raise watermark")?;
        *wm = Some(wm.unwrap_or(0).max(end));
    }
    let sc_sql = "INSERT INTO shielded_token_pool_scans \
                  (token_id,pool_note_count,scanned_height,scanned_protocol_version,last_error) \
                  VALUES (?1,?2,?3,?4,NULL) ON CONFLICT(token_id) DO UPDATE SET \
                  pool_note_count=MAX(COALESCE(pool_note_count,0), excluded.pool_note_count), \
                  scanned_height=MAX(COALESCE(scanned_height,0), excluded.scanned_height), \
                  scanned_protocol_version=MAX(COALESCE(scanned_protocol_version,0), excluded.scanned_protocol_version), \
                  last_error=NULL";
    let cs = to_sql_u64(chunk.total_count, "pool note count")?;
    exec(
        &tx,
        sc_sql,
        params![tok, cs, h, chunk.protocol_version],
        "record scan",
    )?;
    tx.commit().map_err(storage("commit chunk"))?;
    Ok(out)
}

async fn scan_pool<F: TokenPoolNoteSource + ?Sized, S: TokenPoolConnection>(
    source: &F,
    store: &RwLock<S>,
    mut scanner: PoolScanner<'_>,
    cancel: &CancellationToken,
) -> WalletResult<ChunkOutcome> {
    let cap = source.token_pool_chunk_capacity().max(1);
    let low = scanner
        .accounts
        .iter()
        .map(|(_, _, wm)| wm.unwrap_or(0))
        .min()
        .unwrap_or(0);
    let (mut start, mut total) = (low / CHUNK_SIZE * CHUNK_SIZE, ChunkOutcome::default());
    loop {
        if cancel.is_cancelled() {
            return Ok(total);
        }
        let chunk = source
            .token_pool_chunk(scanner.token_id, start, cap)
            .await?;
        let read = chunk.notes.len() as u64;
        let out = with_pool(store, |c| apply_chunk(c, &mut scanner, start, &chunk)).await?;
        total.new_notes += out.new_notes;
        total.newly_spent += out.newly_spent;
        if out.stopped {
            return Ok(total);
        }
        if read < u64::from(cap) {
            let tid = scanner.token_id;
            let hi = with_pool(store, |c| scan_state(c, tid).map(|s| s.pool_note_count)).await?;
            total.covered = hi.is_some_and(|cnt| start + read >= cnt);
            return Ok(total);
        }
        start += read;
    }
}

/// Scan every watched token pool for `accounts`, recording per-pool errors without
/// aborting other pools. Never holds the store lock across network calls.
pub(crate) async fn sync_token_pools<F: TokenPoolNoteSource + ?Sized, S: TokenPoolConnection>(
    source: &F,
    store: &RwLock<S>,
    accounts: &[(SubwalletId, AccountViewingKeys)],
    cancel: &CancellationToken,
) -> TokenPoolSyncSummary {
    let mut summary = TokenPoolSyncSummary::default();
    let Ok(plan) = with_pool(store, |c| {
        let mut by_tok: BTreeMap<Identifier, Vec<(SubwalletId, Option<u64>)>> = BTreeMap::new();
        for (wid, watched) in watches(c)? {
            for w in watched {
                for (id, _) in accounts.iter().filter(|(id, _)| id.wallet_id == wid) {
                    let wm = watermark(c, *id, w.token_id)?;
                    by_tok.entry(w.token_id).or_default().push((*id, wm));
                }
            }
        }
        Ok(by_tok)
    })
    .await
    .map_err(|e| warn!(error = %e, "token pool scan: reading the watched pools failed")) else {
        return summary;
    };
    for (token_id, scanning) in plan {
        if cancel.is_cancelled() {
            break;
        }
        let accts = scanning
            .into_iter()
            .filter_map(|(id, wm)| {
                accounts
                    .iter()
                    .find(|(r, _)| *r == id)
                    .map(|(_, v)| (id, v, wm))
            })
            .collect();
        match scan_pool(
            source,
            store,
            PoolScanner {
                token_id,
                accounts: accts,
            },
            cancel,
        )
        .await
        {
            Ok(out) => {
                summary.new_notes += out.new_notes;
                summary.newly_spent += out.newly_spent;
                if out.covered && !cancel.is_cancelled() {
                    summary.completed.insert(token_id);
                }
            }
            Err(e) => {
                warn!(token = %token_id, error = %e, "token pool scan stopped early");
                let msg = e.to_string();
                if let Err(err) = with_pool(store, |c| record_scan_error(c, token_id, &msg)).await {
                    warn!(token = %token_id, error = %err, "recording the token pool scan error failed");
                }
                summary.failed.insert(token_id, msg);
            }
        }
    }
    if summary.new_notes > 0 || summary.newly_spent > 0 {
        info!(
            new_notes = summary.new_notes,
            newly_spent = summary.newly_spent,
            pools = summary.completed.len(),
            "token pool scan found changes"
        );
    }
    summary
}

#[cfg(test)]
#[path = "token_pool_tests.rs"]
mod tests;
