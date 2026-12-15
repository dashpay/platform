//! `key_exchange_cursors` and `key_exchanges` writer + reader: what each of a
//! wallet's identities knows of the key exchanges, its cursor per
//! bucket and the exchanges it opened (V026).
//!
//! Cursors only move forward (`MAX` on conflict), so a peer process holding a
//! staler view never moves one back, and an exchange already stored under its
//! owner, initiator and id is left as it is, as the in-memory book keeps the
//! first. A rewrap replaces only the stored exchange's wrapped secret.

use std::collections::{BTreeMap, BTreeSet};

use dpp::prelude::Identifier;
use rusqlite::{params, Connection, Transaction};

use platform_wallet::changeset::{KeyExchangeChangeSet, KeyExchangeRewrap};
use platform_wallet::wallet::identity::{StoredKeyExchange, WrappedKeyExchangeSecret};
use platform_wallet::wallet::platform_wallet::WalletId;

use crate::sqlite::error::WalletStorageError;
use crate::sqlite::schema::{assert_identities_belong_to_wallet, id32, wallet_id_to_param};
use crate::sqlite::util::safe_cast::{i64_to_u32, i64_to_u64, u64_to_i64};

/// What one identity's book is restored from.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StoredKeyExchangeBook {
    /// The next position to read, per bucket.
    pub cursors: BTreeMap<u8, u64>,
    /// The exchanges the identity opened.
    pub exchanges: Vec<StoredKeyExchange>,
}

/// Persist `cs`: cursors moved forward, exchanges added, wrapped secrets
/// replaced. Every identity it
/// names must be one of `wallet_id`'s (an identity of another wallet is
/// [`WalletStorageError::WalletIdMismatch`]); a row for an identity with no
/// `identities` row is refused by the foreign key.
pub fn apply(
    tx: &Transaction<'_>,
    wallet_id: &WalletId,
    cs: &KeyExchangeChangeSet,
) -> Result<(), WalletStorageError> {
    let touched: BTreeSet<Identifier> = cs
        .cursors
        .iter()
        .map(|cursor| cursor.identity_id)
        .chain(cs.exchanges.iter().map(|record| record.owner_id))
        .chain(cs.rewrapped.iter().map(|rewrap| rewrap.owner_id))
        .collect();
    assert_identities_belong_to_wallet(tx, wallet_id, &touched)?;

    let mut cursor_stmt = tx.prepare_cached(
        "INSERT INTO key_exchange_cursors (identity_id, bucket, next_position) \
         VALUES (?1, ?2, ?3) \
         ON CONFLICT(identity_id, bucket) DO UPDATE SET \
            next_position = MAX(next_position, excluded.next_position)",
    )?;
    for cursor in &cs.cursors {
        cursor_stmt.execute(params![
            cursor.identity_id.as_slice(),
            i64::from(cursor.bucket),
            u64_to_i64("key_exchange_cursors.next_position", cursor.next_position)?,
        ])?;
    }

    let mut exchange_stmt = tx.prepare_cached(
        "INSERT INTO key_exchanges (owner_id, initiator_id, exchange_id, recipient_id, \
            initiator_key_id, recipient_key_id, bucket, position, block_height, \
            block_time_ms, wrapped_secret) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) \
         ON CONFLICT(owner_id, initiator_id, exchange_id) DO NOTHING",
    )?;
    for record in &cs.exchanges {
        // Named so a field added to `StoredKeyExchange` is a compile error
        // here rather than a column that silently stops being written.
        let StoredKeyExchange {
            exchange_id,
            initiator_id,
            recipient_id,
            initiator_key_id,
            recipient_key_id,
            bucket,
            position,
            block_height,
            block_time_ms,
            ref wrapped_secret,
        } = record.exchange;
        exchange_stmt.execute(params![
            record.owner_id.as_slice(),
            initiator_id.as_slice(),
            exchange_id.as_slice(),
            recipient_id.as_slice(),
            i64::from(initiator_key_id),
            i64::from(recipient_key_id),
            i64::from(bucket),
            u64_to_i64("key_exchanges.position", position)?,
            u64_to_i64("key_exchanges.block_height", block_height)?,
            u64_to_i64("key_exchanges.block_time_ms", block_time_ms)?,
            wrapped_secret.as_bytes().as_slice(),
        ])?;
    }

    let mut rewrap_stmt = tx.prepare_cached(
        "UPDATE key_exchanges SET wrapped_secret = ?4 \
         WHERE owner_id = ?1 AND initiator_id = ?2 AND exchange_id = ?3",
    )?;
    for KeyExchangeRewrap {
        owner_id,
        initiator_id,
        exchange_id,
        wrapped_secret,
    } in &cs.rewrapped
    {
        rewrap_stmt.execute(params![
            owner_id.as_slice(),
            initiator_id.as_slice(),
            exchange_id.as_slice(),
            wrapped_secret.as_bytes().as_slice(),
        ])?;
    }
    Ok(())
}

/// The books of `wallet_id`'s identities, keyed by identity.
pub fn load_for_wallet(
    conn: &Connection,
    wallet_id: &WalletId,
) -> Result<BTreeMap<Identifier, StoredKeyExchangeBook>, WalletStorageError> {
    let wallet_id_param = wallet_id_to_param(wallet_id);
    let mut books: BTreeMap<Identifier, StoredKeyExchangeBook> = BTreeMap::new();

    let mut stmt = conn.prepare_cached(
        "SELECT c.identity_id, c.bucket, c.next_position FROM key_exchange_cursors c \
         JOIN identities i ON i.identity_id = c.identity_id \
         WHERE i.wallet_id IS ?1 ORDER BY c.identity_id, c.bucket",
    )?;
    let mut rows = stmt.query(params![wallet_id_param])?;
    while let Some(row) = rows.next()? {
        let identity_id: Vec<u8> = row.get(0)?;
        let identity_id = Identifier::from(id32("key_exchange_cursors.identity_id", &identity_id)?);
        let bucket = bucket("key_exchange_cursors.bucket", row.get(1)?)?;
        let next_position = i64_to_u64("key_exchange_cursors.next_position", row.get(2)?)?;
        books
            .entry(identity_id)
            .or_default()
            .cursors
            .insert(bucket, next_position);
    }

    let mut stmt = conn.prepare_cached(
        "SELECT k.owner_id, k.initiator_id, k.exchange_id, k.recipient_id, \
            k.initiator_key_id, k.recipient_key_id, k.bucket, k.position, k.block_height, \
            k.block_time_ms, k.wrapped_secret \
         FROM key_exchanges k JOIN identities i ON i.identity_id = k.owner_id \
         WHERE i.wallet_id IS ?1 ORDER BY k.owner_id, k.initiator_id, k.exchange_id",
    )?;
    let mut rows = stmt.query(params![wallet_id_param])?;
    while let Some(row) = rows.next()? {
        let owner_id: Vec<u8> = row.get(0)?;
        let initiator_id: Vec<u8> = row.get(1)?;
        let exchange_id: Vec<u8> = row.get(2)?;
        let recipient_id: Vec<u8> = row.get(3)?;
        let wrapped_secret: Vec<u8> = row.get(10)?;
        let exchange = StoredKeyExchange {
            exchange_id: id32("key_exchanges.exchange_id", &exchange_id)?,
            initiator_id: Identifier::from(id32("key_exchanges.initiator_id", &initiator_id)?),
            recipient_id: Identifier::from(id32("key_exchanges.recipient_id", &recipient_id)?),
            initiator_key_id: i64_to_u32("key_exchanges.initiator_key_id", row.get(4)?)?,
            recipient_key_id: i64_to_u32("key_exchanges.recipient_key_id", row.get(5)?)?,
            bucket: bucket("key_exchanges.bucket", row.get(6)?)?,
            position: i64_to_u64("key_exchanges.position", row.get(7)?)?,
            block_height: i64_to_u64("key_exchanges.block_height", row.get(8)?)?,
            block_time_ms: i64_to_u64("key_exchanges.block_time_ms", row.get(9)?)?,
            wrapped_secret: WrappedKeyExchangeSecret::try_from(wrapped_secret).map_err(|_| {
                WalletStorageError::BlobDecode {
                    reason: "a wrapped secret of a key exchange that is not 61 bytes",
                }
            })?,
        };
        books
            .entry(Identifier::from(id32("key_exchanges.owner_id", &owner_id)?))
            .or_default()
            .exchanges
            .push(exchange);
    }
    Ok(books)
}

/// A stored bucket, which the schema's CHECK keeps below 256.
fn bucket(field: &'static str, value: i64) -> Result<u8, WalletStorageError> {
    u8::try_from(i64_to_u32(field, value)?).map_err(|_| WalletStorageError::BlobDecode {
        reason: "a key exchange bucket above 255",
    })
}
