//! `key_exchange_cursors` and `key_exchanges` writer + reader: what each of a
//! wallet's identities knows of the key exchanges, its cursor per
//! bucket and the exchanges it opened (V026); and what it read under them:
//! `key_exchange_read_heights`, `key_exchange_tag_keys`,
//! `key_exchange_channel_counters`, `exchange_document_cursors` and the
//! DashPay contact requests opened through them.
//!
//! Cursors, read heights and counters only move forward (`MAX` on conflict),
//! so a peer process holding a staler view never moves one back, and an
//! exchange, a tag key or a request already stored under its key is left as
//! it is, as the in-memory book keeps the first. A rewrap replaces only the
//! stored exchange's wrapped secret.

use std::collections::{BTreeMap, BTreeSet};

use dash_sdk::platform::dashpay::{
    PrivateContactRequestV2, PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOTS,
    PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOT_LEN,
};
use dpp::prelude::Identifier;
use rusqlite::{params, Connection, Row, Transaction};

use platform_wallet::changeset::{KeyExchangeChangeSet, KeyExchangeRewrap};
use platform_wallet::wallet::identity::{
    ExchangeWriter, KeyExchangeDocumentsRestore, PrivateContactRequestV2Contents,
    StoredKeyExchange, StoredPrivateContactRequestV2, WrappedKeyExchangeSecret,
};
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
    /// What it read under them.
    pub documents: KeyExchangeDocumentsRestore,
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
        .chain(
            cs.exchanges_read_to
                .iter()
                .map(|read_to| read_to.identity_id),
        )
        .chain(cs.tag_keys.iter().map(|tag_key| tag_key.owner_id))
        .chain(cs.channel_counters.iter().map(|counter| counter.owner_id))
        .chain(cs.document_cursors.iter().map(|cursor| cursor.owner_id))
        .chain(
            cs.private_contact_requests_v2
                .iter()
                .map(|record| record.owner_id),
        )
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
    apply_exchange_documents(tx, cs)
}

/// Persist what `cs` read under the exchanges: after the exchanges, which the
/// tag keys and the requests reference, and the tag keys before the counters.
fn apply_exchange_documents(
    tx: &Transaction<'_>,
    cs: &KeyExchangeChangeSet,
) -> Result<(), WalletStorageError> {
    let mut read_to_stmt = tx.prepare_cached(
        "INSERT INTO key_exchange_read_heights (identity_id, exchanges_read_to) \
         VALUES (?1, ?2) \
         ON CONFLICT(identity_id) DO UPDATE SET \
            exchanges_read_to = MAX(exchanges_read_to, excluded.exchanges_read_to)",
    )?;
    for read_to in &cs.exchanges_read_to {
        read_to_stmt.execute(params![
            read_to.identity_id.as_slice(),
            u64_to_i64(
                "key_exchange_read_heights.exchanges_read_to",
                read_to.height
            )?,
        ])?;
    }

    let mut tag_key_stmt = tx.prepare_cached(
        "INSERT INTO key_exchange_tag_keys (owner_id, initiator_id, exchange_id, contract_id, \
            document_type_name, writer_id, tag_key) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
         ON CONFLICT(owner_id, initiator_id, exchange_id, contract_id, document_type_name, \
            writer_id) DO NOTHING",
    )?;
    for entry in &cs.tag_keys {
        let writer = &entry.writer;
        tag_key_stmt.execute(params![
            entry.owner_id.as_slice(),
            writer.initiator_id.as_slice(),
            writer.exchange_id.as_slice(),
            writer.contract_id.as_slice(),
            writer.document_type_name,
            writer.writer_id.as_slice(),
            entry.tag_key.as_slice(),
        ])?;
    }

    let mut counter_stmt = tx.prepare_cached(
        "INSERT INTO key_exchange_channel_counters (owner_id, initiator_id, exchange_id, \
            contract_id, document_type_name, writer_id, bucket, highest_opened) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
         ON CONFLICT(owner_id, initiator_id, exchange_id, contract_id, document_type_name, \
            writer_id, bucket) DO UPDATE SET \
            highest_opened = MAX(highest_opened, excluded.highest_opened)",
    )?;
    for counter in &cs.channel_counters {
        let writer = &counter.writer;
        counter_stmt.execute(params![
            counter.owner_id.as_slice(),
            writer.initiator_id.as_slice(),
            writer.exchange_id.as_slice(),
            writer.contract_id.as_slice(),
            writer.document_type_name,
            writer.writer_id.as_slice(),
            i64::from(counter.bucket),
            u64_to_i64(
                "key_exchange_channel_counters.highest_opened",
                counter.highest_opened,
            )?,
        ])?;
    }

    let mut cursor_stmt = tx.prepare_cached(
        "INSERT INTO exchange_document_cursors (owner_id, contract_id, \
            document_type_name, bucket, next_position) \
         VALUES (?1, ?2, ?3, ?4, ?5) \
         ON CONFLICT(owner_id, contract_id, document_type_name, bucket) DO UPDATE SET \
            next_position = MAX(next_position, excluded.next_position)",
    )?;
    for cursor in &cs.document_cursors {
        cursor_stmt.execute(params![
            cursor.owner_id.as_slice(),
            cursor.contract_id.as_slice(),
            cursor.document_type_name,
            i64::from(cursor.bucket),
            u64_to_i64(
                "exchange_document_cursors.next_position",
                cursor.next_position,
            )?,
        ])?;
    }

    let mut request_stmt = tx.prepare_cached(
        "INSERT INTO private_contact_requests_v2 (owner_id, bucket, position, initiator_id, \
            exchange_id, writer_id, counter, block_height, block_time_ms, account_reference, \
            address_roots, account_label, auto_accept_proof, shielded_address, rejected_reason, \
            entry_hash, entry_salt, payload_hash) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, \
            ?18) \
         ON CONFLICT DO NOTHING",
    )?;
    for record in &cs.private_contact_requests_v2 {
        // Named so a field added to the request is a compile error here rather
        // than a column that silently stops being written.
        let StoredPrivateContactRequestV2 {
            bucket,
            position,
            initiator_id,
            exchange_id,
            writer_id,
            counter,
            block_height,
            block_time_ms,
            ref contents,
            entry_hash,
            entry_salt,
            payload_hash,
        } = record.request;
        let (request, rejected_reason) = match contents {
            PrivateContactRequestV2Contents::Request(request) => (Some(request), None),
            PrivateContactRequestV2Contents::Rejected(reason) => (None, Some(reason.as_str())),
        };
        request_stmt.execute(params![
            record.owner_id.as_slice(),
            i64::from(bucket),
            u64_to_i64("private_contact_requests_v2.position", position)?,
            initiator_id.as_slice(),
            exchange_id.as_slice(),
            writer_id.as_slice(),
            u64_to_i64("private_contact_requests_v2.counter", counter)?,
            u64_to_i64("private_contact_requests_v2.block_height", block_height)?,
            u64_to_i64("private_contact_requests_v2.block_time_ms", block_time_ms)?,
            request.map(|request| i64::from(request.account_reference)),
            request.map(|request| request.address_roots.concat()),
            request.and_then(|request| request.account_label.as_deref()),
            request.and_then(|request| request.auto_accept_proof.as_deref()),
            request.and_then(|request| request.shielded_address.as_ref().map(|a| a.as_slice())),
            rejected_reason,
            entry_hash.as_slice(),
            entry_salt.as_slice(),
            payload_hash.as_slice(),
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
    load_exchange_documents(conn, &wallet_id_param, &mut books)?;
    Ok(books)
}

/// The id at column `index` of `row`, named `field`.
fn identifier(
    row: &Row<'_>,
    index: usize,
    field: &'static str,
) -> Result<Identifier, WalletStorageError> {
    let bytes: Vec<u8> = row.get(index)?;
    Ok(Identifier::from(id32(field, &bytes)?))
}

/// The writer the six columns from `first` of `row` name.
fn exchange_writer(
    row: &Row<'_>,
    first: usize,
    table: &'static str,
) -> Result<ExchangeWriter, WalletStorageError> {
    let exchange_id: Vec<u8> = row.get(first + 1)?;
    Ok(ExchangeWriter {
        initiator_id: identifier(row, first, table)?,
        exchange_id: id32(table, &exchange_id)?,
        contract_id: identifier(row, first + 2, table)?,
        document_type_name: row.get(first + 3)?,
        writer_id: identifier(row, first + 4, table)?,
    })
}

/// What `wallet_id`'s identities read under their exchanges, into `books`.
fn load_exchange_documents(
    conn: &Connection,
    wallet_id_param: &impl rusqlite::ToSql,
    books: &mut BTreeMap<Identifier, StoredKeyExchangeBook>,
) -> Result<(), WalletStorageError> {
    let mut stmt = conn.prepare_cached(
        "SELECT h.identity_id, h.exchanges_read_to FROM key_exchange_read_heights h \
         JOIN identities i ON i.identity_id = h.identity_id WHERE i.wallet_id IS ?1",
    )?;
    let mut rows = stmt.query(params![wallet_id_param])?;
    while let Some(row) = rows.next()? {
        let identity_id = identifier(row, 0, "key_exchange_read_heights.identity_id")?;
        let height = i64_to_u64("key_exchange_read_heights.exchanges_read_to", row.get(1)?)?;
        books
            .entry(identity_id)
            .or_default()
            .documents
            .exchanges_read_to = Some(height);
    }

    let mut stmt = conn.prepare_cached(
        "SELECT t.owner_id, t.initiator_id, t.exchange_id, t.contract_id, \
            t.document_type_name, t.writer_id, t.tag_key FROM key_exchange_tag_keys t \
         JOIN identities i ON i.identity_id = t.owner_id WHERE i.wallet_id IS ?1",
    )?;
    let mut rows = stmt.query(params![wallet_id_param])?;
    while let Some(row) = rows.next()? {
        let owner_id = identifier(row, 0, "key_exchange_tag_keys.owner_id")?;
        let writer = exchange_writer(row, 1, "key_exchange_tag_keys")?;
        let tag_key: Vec<u8> = row.get(6)?;
        books
            .entry(owner_id)
            .or_default()
            .documents
            .tag_keys
            .insert(writer, id32("key_exchange_tag_keys.tag_key", &tag_key)?);
    }

    let mut stmt = conn.prepare_cached(
        "SELECT c.owner_id, c.initiator_id, c.exchange_id, c.contract_id, \
            c.document_type_name, c.writer_id, c.bucket, c.highest_opened \
         FROM key_exchange_channel_counters c \
         JOIN identities i ON i.identity_id = c.owner_id WHERE i.wallet_id IS ?1",
    )?;
    let mut rows = stmt.query(params![wallet_id_param])?;
    while let Some(row) = rows.next()? {
        let owner_id = identifier(row, 0, "key_exchange_channel_counters.owner_id")?;
        let writer = exchange_writer(row, 1, "key_exchange_channel_counters")?;
        let bucket = bucket("key_exchange_channel_counters.bucket", row.get(6)?)?;
        let highest_opened =
            i64_to_u64("key_exchange_channel_counters.highest_opened", row.get(7)?)?;
        books
            .entry(owner_id)
            .or_default()
            .documents
            .channel_counters
            .insert((writer, bucket), highest_opened);
    }

    let mut stmt = conn.prepare_cached(
        "SELECT c.owner_id, c.contract_id, c.document_type_name, c.bucket, c.next_position \
         FROM exchange_document_cursors c \
         JOIN identities i ON i.identity_id = c.owner_id WHERE i.wallet_id IS ?1",
    )?;
    let mut rows = stmt.query(params![wallet_id_param])?;
    while let Some(row) = rows.next()? {
        let owner_id = identifier(row, 0, "exchange_document_cursors.owner_id")?;
        let contract_id = identifier(row, 1, "exchange_document_cursors.contract_id")?;
        let document_type_name: String = row.get(2)?;
        let bucket = document_bucket("exchange_document_cursors.bucket", row.get(3)?)?;
        let next_position = i64_to_u64("exchange_document_cursors.next_position", row.get(4)?)?;
        books
            .entry(owner_id)
            .or_default()
            .documents
            .document_cursors
            .insert((contract_id, document_type_name, bucket), next_position);
    }

    let mut stmt = conn.prepare_cached(
        "SELECT r.owner_id, r.bucket, r.position, r.initiator_id, r.exchange_id, r.writer_id, \
            r.counter, r.block_height, r.block_time_ms, r.account_reference, r.address_roots, \
            r.account_label, r.auto_accept_proof, r.shielded_address, r.rejected_reason, \
            r.entry_hash, r.entry_salt, r.payload_hash \
         FROM private_contact_requests_v2 r \
         JOIN identities i ON i.identity_id = r.owner_id WHERE i.wallet_id IS ?1 \
         ORDER BY r.owner_id, r.bucket, r.position",
    )?;
    let mut rows = stmt.query(params![wallet_id_param])?;
    while let Some(row) = rows.next()? {
        let owner_id = identifier(row, 0, "private_contact_requests_v2.owner_id")?;
        let exchange_id: Vec<u8> = row.get(4)?;
        let rejected_reason: Option<String> = row.get(14)?;
        let entry_hash: Vec<u8> = row.get(15)?;
        let entry_salt: Vec<u8> = row.get(16)?;
        let payload_hash: Vec<u8> = row.get(17)?;
        let contents = match rejected_reason {
            Some(reason) => PrivateContactRequestV2Contents::Rejected(reason),
            None => PrivateContactRequestV2Contents::Request(stored_request(row)?),
        };
        books
            .entry(owner_id)
            .or_default()
            .documents
            .private_contact_requests_v2
            .push(StoredPrivateContactRequestV2 {
                bucket: document_bucket("private_contact_requests_v2.bucket", row.get(1)?)?,
                position: i64_to_u64("private_contact_requests_v2.position", row.get(2)?)?,
                initiator_id: identifier(row, 3, "private_contact_requests_v2.initiator_id")?,
                exchange_id: id32("private_contact_requests_v2.exchange_id", &exchange_id)?,
                writer_id: identifier(row, 5, "private_contact_requests_v2.writer_id")?,
                counter: i64_to_u64("private_contact_requests_v2.counter", row.get(6)?)?,
                block_height: i64_to_u64("private_contact_requests_v2.block_height", row.get(7)?)?,
                block_time_ms: i64_to_u64(
                    "private_contact_requests_v2.block_time_ms",
                    row.get(8)?,
                )?,
                contents,
                entry_hash: id32("private_contact_requests_v2.entry_hash", &entry_hash)?,
                entry_salt: entry_salt
                    .try_into()
                    .map_err(|_| WalletStorageError::BlobDecode {
                        reason: "private_contact_requests_v2.entry_salt is not 16 bytes",
                    })?,
                payload_hash: id32("private_contact_requests_v2.payload_hash", &payload_hash)?,
            });
    }
    Ok(())
}

/// The request the payload columns (9 to 13) of a row that is not rejected hold.
fn stored_request(row: &Row<'_>) -> Result<PrivateContactRequestV2, WalletStorageError> {
    let missing = |reason| WalletStorageError::BlobDecode { reason };
    let account_reference: Option<i64> = row.get(9)?;
    let account_reference = i64_to_u32(
        "private_contact_requests_v2.account_reference",
        account_reference.ok_or(missing(
            "a contact request through an exchange with no account reference",
        ))?,
    )?;
    let roots: Option<Vec<u8>> = row.get(10)?;
    let roots = roots.ok_or(missing(
        "a contact request through an exchange with no address roots",
    ))?;
    let (chunks, rest) = roots.as_chunks::<PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOT_LEN>();
    let address_roots: [[u8; PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOT_LEN];
        PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOTS] = chunks
        .try_into()
        .ok()
        .filter(|_| rest.is_empty())
        .ok_or(missing(
            "contact request address roots that are not 16 of 32 bytes",
        ))?;
    let shielded_address: Option<Vec<u8>> = row.get(13)?;
    let shielded_address = shielded_address
        .map(|address| {
            <[u8; 43]>::try_from(address.as_slice())
                .map_err(|_| missing("a contact request shielded address that is not 43 bytes"))
        })
        .transpose()?;
    Ok(PrivateContactRequestV2 {
        account_reference,
        address_roots,
        account_label: row.get(11)?,
        auto_accept_proof: row.get(12)?,
        shielded_address,
    })
}

/// A stored bucket of a document type, which the schema's CHECK keeps below 65,536.
fn document_bucket(field: &'static str, value: i64) -> Result<u16, WalletStorageError> {
    u16::try_from(i64_to_u32(field, value)?).map_err(|_| WalletStorageError::BlobDecode {
        reason: "a document bucket above 65,535",
    })
}

/// A stored bucket, which the schema's CHECK keeps below 256.
fn bucket(field: &'static str, value: i64) -> Result<u8, WalletStorageError> {
    u8::try_from(i64_to_u32(field, value)?).map_err(|_| WalletStorageError::BlobDecode {
        reason: "a key exchange bucket above 255",
    })
}
