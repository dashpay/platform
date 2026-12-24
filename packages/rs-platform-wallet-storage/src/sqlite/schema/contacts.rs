//! Unified `contacts` table writer and per-wallet reader.
//!
//! One row per `(wallet_id, owner_id, contact_id)` relationship. The
//! `state` column records which lifecycle stage the relationship is in
//! (`sent` / `received` / `established`), collapsing what used to be
//! three sibling tables into one. A pending relationship is `sent` XOR
//! `received` and carries only the matching request; an `established`
//! relationship carries both requests plus the four metadata columns
//! (`alias`, `note`, `is_hidden`, `accepted_accounts`).
//!
//! A request is stored one column per `ContactRequest` field, as
//! `outgoing_<field>` and `incoming_<field>` (V024). A field the type gains
//! is a column a migration adds, so no stored row has to be decoded again.

use rusqlite::types::{Value, ValueRef};
use rusqlite::{params, params_from_iter, Row, Transaction};

use platform_wallet::changeset::ContactChangeSet;
use platform_wallet::wallet::platform_wallet::WalletId;

use crate::sqlite::error::WalletStorageError;
use crate::sqlite::load_ctx::{LoadCtx, LoadSite};
use crate::sqlite::schema::blob;
use crate::sqlite::util::safe_cast::{i64_to_u32, i64_to_u64, u64_to_i64};

use dpp::prelude::Identifier;
use platform_wallet::changeset::{
    ContactRequestEntry, ReceivedContactRequestKey, SentContactRequestKey,
};
use platform_wallet::wallet::identity::{ContactRequest, EstablishedContact};
use rusqlite::Connection;
use std::collections::BTreeMap;

// PUBLIC material only: the accepted-account index (a list of account
// indices).
crate::sqlite::schema::blob::impl_persistable_blob!(Vec<u32>);

/// Which of a row's two requests a column belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RequestSide {
    Outgoing,
    Incoming,
}

/// Number of columns one request takes: one per `ContactRequest` field.
const REQUEST_COLUMN_COUNT: usize = 11;

impl RequestSide {
    /// The side's columns, in `ContactRequest` field order. [`request_values`]
    /// and [`decode_request`] follow the same order. A migration must not
    /// use this list: it grows with the type, and a migration names the
    /// columns that existed when it was written.
    pub(crate) fn columns(self) -> &'static [&'static str; REQUEST_COLUMN_COUNT] {
        match self {
            Self::Outgoing => &[
                "outgoing_sender_id",
                "outgoing_recipient_id",
                "outgoing_sender_key_index",
                "outgoing_recipient_key_index",
                "outgoing_account_reference",
                "outgoing_encrypted_account_label",
                "outgoing_encrypted_public_key",
                "outgoing_auto_accept_proof",
                "outgoing_core_height_created_at",
                "outgoing_created_at",
                "outgoing_encrypted_shielded_address",
            ],
            Self::Incoming => &[
                "incoming_sender_id",
                "incoming_recipient_id",
                "incoming_sender_key_index",
                "incoming_recipient_key_index",
                "incoming_account_reference",
                "incoming_encrypted_account_label",
                "incoming_encrypted_public_key",
                "incoming_auto_accept_proof",
                "incoming_core_height_created_at",
                "incoming_created_at",
                "incoming_encrypted_shielded_address",
            ],
        }
    }

    /// `a, b, …` over the side's columns.
    fn column_list(self) -> String {
        self.columns().join(", ")
    }

    /// `a = excluded.a, b = excluded.b, …` over the side's columns.
    fn excluded_assignments(self) -> String {
        self.columns()
            .iter()
            .map(|column| format!("{column} = excluded.{column}"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn missing(self) -> WalletStorageError {
        WalletStorageError::blob_decode(match self {
            Self::Outgoing => "contacts row is missing its outgoing request",
            Self::Incoming => "contacts row is missing its incoming request",
        })
    }

    fn malformed(self) -> WalletStorageError {
        WalletStorageError::blob_decode(match self {
            Self::Outgoing => "contacts row holds a malformed outgoing request",
            Self::Incoming => "contacts row holds a malformed incoming request",
        })
    }
}

/// `?first, ?first+1, …` for `count` parameters.
fn placeholders(first: usize, count: usize) -> String {
    (first..first + count)
        .map(|index| format!("?{index}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Refuse a request field larger than the crate's blob cap, as the bincode
/// record a request used to be stored as did.
fn check_field_size(len: usize) -> Result<(), WalletStorageError> {
    blob::check_size(i64::try_from(len).unwrap_or(i64::MAX))
}

fn bounded_blob(bytes: &[u8]) -> Result<Value, WalletStorageError> {
    check_field_size(bytes.len())?;
    Ok(Value::Blob(bytes.to_vec()))
}

fn optional_blob(bytes: &Option<Vec<u8>>) -> Result<Value, WalletStorageError> {
    bytes.as_deref().map_or(Ok(Value::Null), bounded_blob)
}

/// The values of a request's columns, in [`RequestSide::columns`] order.
///
/// The destructuring names every field, so a field added to `ContactRequest`
/// fails to compile here until it is given a column.
fn request_values(
    side: RequestSide,
    request: &ContactRequest,
) -> Result<[Value; REQUEST_COLUMN_COUNT], WalletStorageError> {
    let ContactRequest {
        sender_id,
        recipient_id,
        sender_key_index,
        recipient_key_index,
        account_reference,
        encrypted_account_label,
        encrypted_public_key,
        auto_accept_proof,
        core_height_created_at,
        created_at,
        encrypted_shielded_address,
    } = request;
    Ok([
        Value::Blob(sender_id.to_vec()),
        Value::Blob(recipient_id.to_vec()),
        Value::Integer(i64::from(*sender_key_index)),
        Value::Integer(i64::from(*recipient_key_index)),
        Value::Integer(i64::from(*account_reference)),
        optional_blob(encrypted_account_label)?,
        bounded_blob(encrypted_public_key)?,
        optional_blob(auto_accept_proof)?,
        Value::Integer(i64::from(*core_height_created_at)),
        Value::Integer(u64_to_i64(side.columns()[9], *created_at)?),
        optional_blob(encrypted_shielded_address)?,
    ])
}

/// Rebuild a request from its columns, read in [`RequestSide::columns`]
/// order. A request with no columns set is absent, which is a hard error on
/// a state that requires it (a pending row missing its request, or an
/// established row missing either side) — the shape invariant is part of the
/// on-disk contract. A request with only some of its required columns set, or
/// a column of the wrong type, is malformed.
fn decode_request(
    side: RequestSide,
    values: [Value; REQUEST_COLUMN_COUNT],
) -> Result<ContactRequest, WalletStorageError> {
    if values.iter().all(|value| matches!(value, Value::Null)) {
        return Err(side.missing());
    }
    let columns = side.columns();
    let [sender_id, recipient_id, sender_key_index, recipient_key_index, account_reference, encrypted_account_label, encrypted_public_key, auto_accept_proof, core_height_created_at, created_at, encrypted_shielded_address] =
        values;
    let blob = |value: Value| match value {
        Value::Blob(bytes) => Ok(bytes),
        _ => Err(side.malformed()),
    };
    let optional_blob = |value: Value| match value {
        Value::Null => Ok(None),
        Value::Blob(bytes) => Ok(Some(bytes)),
        _ => Err(side.malformed()),
    };
    let integer = |value: Value| match value {
        Value::Integer(integer) => Ok(integer),
        _ => Err(side.malformed()),
    };
    let identifier = |column: &'static str, value: Value| {
        blob(value).and_then(|bytes| super::id32(column, &bytes).map(Identifier::from))
    };
    Ok(ContactRequest {
        sender_id: identifier(columns[0], sender_id)?,
        recipient_id: identifier(columns[1], recipient_id)?,
        sender_key_index: i64_to_u32(columns[2], integer(sender_key_index)?)?,
        recipient_key_index: i64_to_u32(columns[3], integer(recipient_key_index)?)?,
        account_reference: i64_to_u32(columns[4], integer(account_reference)?)?,
        encrypted_account_label: optional_blob(encrypted_account_label)?,
        encrypted_public_key: blob(encrypted_public_key)?,
        auto_accept_proof: optional_blob(auto_accept_proof)?,
        core_height_created_at: i64_to_u32(columns[8], integer(core_height_created_at)?)?,
        created_at: i64_to_u64(columns[9], integer(created_at)?)?,
        encrypted_shielded_address: optional_blob(encrypted_shielded_address)?,
    })
}

/// One side's request columns as read, or why they were not taken: the
/// failure belongs to the row, so the caller hands it to the load policy.
type RequestValues = Result<[Value; REQUEST_COLUMN_COUNT], WalletStorageError>;

/// Read one side's request columns, starting at result column `first`. A
/// BLOB over the crate's blob cap is refused before it is copied.
fn read_request_values(row: &Row<'_>, first: usize) -> rusqlite::Result<RequestValues> {
    let mut values: [Value; REQUEST_COLUMN_COUNT] = std::array::from_fn(|_| Value::Null);
    for (offset, value) in values.iter_mut().enumerate() {
        // Read by storage class. No request column is TEXT or REAL, so such
        // a value is carried as an empty marker for `decode_request` to
        // refuse with the rest of the row; converting it would fail the
        // whole load on text that is not UTF-8.
        *value = match row.get_ref(first + offset)? {
            ValueRef::Null => Value::Null,
            ValueRef::Integer(integer) => Value::Integer(integer),
            ValueRef::Blob(bytes) => match check_field_size(bytes.len()) {
                Ok(()) => Value::Blob(bytes.to_vec()),
                Err(too_large) => return Ok(Err(too_large)),
            },
            ValueRef::Real(real) => Value::Real(real),
            ValueRef::Text(_) => Value::Text(String::new()),
        };
    }
    Ok(Ok(values))
}

/// The leading key and state parameters of a `contacts` upsert, followed by
/// `rest`.
fn upsert_params(
    wallet_id: &WalletId,
    owner_id: &Identifier,
    contact_id: &Identifier,
    state: &'static str,
    rest: impl IntoIterator<Item = Value>,
) -> Vec<Value> {
    let mut values = vec![
        Value::Blob(wallet_id.to_vec()),
        Value::Blob(owner_id.to_vec()),
        Value::Blob(contact_id.to_vec()),
        Value::Text(state.to_string()),
    ];
    values.extend(rest);
    values
}

/// Single source of truth for the `contacts.state` TEXT-column domain.
///
/// One label per lifecycle stage of a DashPay contact relationship
/// (writer side: [`contact_state_db_label`]). The migrations interpolate
/// nothing: V001 freezes its own copy of this domain into a
/// `CHECK (state IN (...))` clause, because a generated-SQL change breaks
/// that migration's Refinery checksum on every database that already applied
/// it. `contact_state_labels_match_enum` enforces set-equality between this
/// array and the writer's output; `contact_state_labels_frozen_in_v001` pins
/// it to V001's frozen list.
#[cfg(test)]
pub(crate) const CONTACT_STATE_LABELS: &[&str] = &["sent", "received", "established"];

/// Lifecycle stage of a `contacts` row.
///
/// Not an upstream type — it names which [`ContactChangeSet`] slot a
/// row originated from, so the writer can stamp the `state` column and
/// the reader can bucket rows back into the right changeset map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContactState {
    Sent,
    Received,
    Established,
}

/// Stable database label for a [`ContactState`].
fn contact_state_db_label(state: ContactState) -> &'static str {
    match state {
        ContactState::Sent => "sent",
        ContactState::Received => "received",
        ContactState::Established => "established",
    }
}

/// Parse a `contacts.state` label back into a [`ContactState`]. An
/// unknown label is a hard error — the migration's `CHECK` constraint
/// already rejects writes outside the domain, so reaching this arm
/// means on-disk corruption or a forward-incompatible row.
fn contact_state_from_label(label: &str) -> Result<ContactState, WalletStorageError> {
    match label {
        "sent" => Ok(ContactState::Sent),
        "received" => Ok(ContactState::Received),
        "established" => Ok(ContactState::Established),
        _ => Err(WalletStorageError::blob_decode(
            "contacts.state column holds an unknown lifecycle label",
        )),
    }
}

/// Storage-internal snapshot of one wallet's `contacts` rows.
///
/// Mirrors the populated-only subset of
/// [`ContactChangeSet`](platform_wallet::changeset::ContactChangeSet);
/// `removed_*` are absent because deletes never reach storage as rows
/// (the writer applies them as `DELETE`s). Consumed by
/// [`load_prekeyed`](super::identities::load_prekeyed) to rehydrate each
/// identity's contact maps at load time.
#[derive(Debug, Default, PartialEq)]
pub struct ContactsRecords {
    pub sent_requests: BTreeMap<SentContactRequestKey, ContactRequestEntry>,
    pub incoming_requests: BTreeMap<ReceivedContactRequestKey, ContactRequestEntry>,
    pub established: BTreeMap<SentContactRequestKey, EstablishedContact>,
}

/// Apply a [`ContactChangeSet`] onto the unified `contacts` table.
///
/// Ordering matches the previous three-table writer: inserts before
/// removes. The auto-establishment contract is honoured by `state`
/// precedence — a pending upsert (`sent` / `received`) never downgrades
/// an already-`established` row, and an `established` upsert collapses
/// any prior pending row for the same pair (both requests + the
/// five metadata columns are set, `state = 'established'`).
pub fn apply(
    tx: &Transaction<'_>,
    wallet_id: &WalletId,
    cs: &ContactChangeSet,
) -> Result<(), WalletStorageError> {
    if !cs.sent_requests.is_empty() {
        // Pending-sent upsert. The outgoing request is set; `state` becomes
        // 'sent' UNLESS the row is already established (don't downgrade)
        // or an incoming request is already stored — in which case
        // both sides are present and the row promotes to 'established' in
        // the same statement. The inserted label flows through
        // `contact_state_db_label` so it stays the writer's codomain.
        let sent = contact_state_db_label(ContactState::Sent);
        let side = RequestSide::Outgoing;
        let mut stmt = tx.prepare_cached(&format!(
            "INSERT INTO contacts (wallet_id, owner_id, contact_id, state, {columns}) \
             VALUES (?1, ?2, ?3, ?4, {values}) \
             ON CONFLICT(wallet_id, owner_id, contact_id) DO UPDATE SET \
                {assignments}, \
                state = CASE \
                    WHEN contacts.state = 'established' THEN 'established' \
                    WHEN contacts.incoming_encrypted_public_key IS NOT NULL THEN 'established' \
                    ELSE excluded.state END",
            columns = side.column_list(),
            values = placeholders(5, REQUEST_COLUMN_COUNT),
            assignments = side.excluded_assignments(),
        ))?;
        for (key, entry) in &cs.sent_requests {
            stmt.execute(params_from_iter(upsert_params(
                wallet_id,
                &key.owner_id,
                &key.recipient_id,
                sent,
                request_values(side, &entry.request)?,
            )))?;
        }
    }
    if !cs.removed_sent.is_empty() {
        // Pending-sent tombstone. State-filtered: the contacts table is one
        // row per pair, so an unfiltered DELETE would also destroy an
        // `established` row — both requests plus the user's
        // alias/note/hidden/accepted-accounts — if an emitter ever produced
        // a pending tombstone for an established pair. The changeset
        // contract says `removed_sent` means "the pending sent entry was
        // removed", so the writer only ever deletes a pending-sent row.
        let sent = contact_state_db_label(ContactState::Sent);
        let mut stmt = tx.prepare_cached(
            "DELETE FROM contacts \
             WHERE wallet_id = ?1 AND owner_id = ?2 AND contact_id = ?3 AND state = ?4",
        )?;
        for key in &cs.removed_sent {
            stmt.execute(params![
                wallet_id.as_slice(),
                key.owner_id.as_slice(),
                key.recipient_id.as_slice(),
                sent,
            ])?;
        }
    }
    if !cs.incoming_requests.is_empty() {
        // Pending-received upsert. Symmetric to the sent path: the incoming
        // request is set, `state` becomes 'received' unless the row is
        // already established or an outgoing request is already stored — in
        // which case both sides are present and the row promotes to
        // 'established' in the same statement.
        let received = contact_state_db_label(ContactState::Received);
        let side = RequestSide::Incoming;
        let mut stmt = tx.prepare_cached(&format!(
            "INSERT INTO contacts (wallet_id, owner_id, contact_id, state, {columns}) \
             VALUES (?1, ?2, ?3, ?4, {values}) \
             ON CONFLICT(wallet_id, owner_id, contact_id) DO UPDATE SET \
                {assignments}, \
                state = CASE \
                    WHEN contacts.state = 'established' THEN 'established' \
                    WHEN contacts.outgoing_encrypted_public_key IS NOT NULL THEN 'established' \
                    ELSE excluded.state END",
            columns = side.column_list(),
            values = placeholders(5, REQUEST_COLUMN_COUNT),
            assignments = side.excluded_assignments(),
        ))?;
        for (key, entry) in &cs.incoming_requests {
            stmt.execute(params_from_iter(upsert_params(
                wallet_id,
                &key.owner_id,
                &key.sender_id,
                received,
                request_values(side, &entry.request)?,
            )))?;
        }
    }
    if !cs.removed_incoming.is_empty() {
        // Pending-received tombstone. State-filtered for the same reason
        // as `removed_sent` above: never let a pending tombstone destroy
        // an `established` pair-row.
        let received = contact_state_db_label(ContactState::Received);
        let mut stmt = tx.prepare_cached(
            "DELETE FROM contacts \
             WHERE wallet_id = ?1 AND owner_id = ?2 AND contact_id = ?3 AND state = ?4",
        )?;
        for key in &cs.removed_incoming {
            stmt.execute(params![
                wallet_id.as_slice(),
                key.owner_id.as_slice(),
                key.sender_id.as_slice(),
                received,
            ])?;
        }
    }
    if !cs.established.is_empty() {
        // Establishment collapses any prior pending row for the pair: set
        // both requests + the five metadata columns and force the
        // `established` state.
        let established_label = contact_state_db_label(ContactState::Established);
        let (outgoing, incoming) = (RequestSide::Outgoing, RequestSide::Incoming);
        let mut stmt = tx.prepare_cached(&format!(
            "INSERT INTO contacts \
                (wallet_id, owner_id, contact_id, state, \
                 alias, note, is_hidden, accepted_accounts, payment_channel_broken, \
                 external_account_reference, contact_shielded_address, \
                 {outgoing_columns}, {incoming_columns}) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, \
                     {outgoing_values}, {incoming_values}) \
             ON CONFLICT(wallet_id, owner_id, contact_id) DO UPDATE SET \
                state = excluded.state, \
                alias = excluded.alias, \
                note = excluded.note, \
                is_hidden = excluded.is_hidden, \
                accepted_accounts = excluded.accepted_accounts, \
                payment_channel_broken = excluded.payment_channel_broken, \
                external_account_reference = excluded.external_account_reference, \
                contact_shielded_address = excluded.contact_shielded_address, \
                {outgoing_assignments}, {incoming_assignments}",
            outgoing_columns = outgoing.column_list(),
            incoming_columns = incoming.column_list(),
            outgoing_values = placeholders(12, REQUEST_COLUMN_COUNT),
            incoming_values = placeholders(12 + REQUEST_COLUMN_COUNT, REQUEST_COLUMN_COUNT),
            outgoing_assignments = outgoing.excluded_assignments(),
            incoming_assignments = incoming.excluded_assignments(),
        ))?;
        for (key, established) in &cs.established {
            let metadata = [
                established.alias.clone().map_or(Value::Null, Value::Text),
                established.note.clone().map_or(Value::Null, Value::Text),
                Value::Integer(i64::from(established.is_hidden)),
                Value::Blob(blob::encode(&established.accepted_accounts)?),
                Value::Integer(i64::from(established.payment_channel_broken)),
                // Written as handed. `WalletPersister::store` strips it on a
                // backend that cannot keep it beside its account
                // (`persists_outbound_account_markers`), and the manager's
                // load clears any restored marker it cannot trust, so a
                // direct caller of this store is covered on the way back.
                established
                    .external_account_reference
                    .map_or(Value::Null, |reference| {
                        Value::Integer(i64::from(reference))
                    }),
                // Restored beside the marker: a restored marker spares the
                // rebuild that would read the address from the request again.
                established
                    .contact_shielded_address
                    .map_or(Value::Null, |address| Value::Blob(address.to_vec())),
            ];
            stmt.execute(params_from_iter(upsert_params(
                wallet_id,
                &key.owner_id,
                &key.recipient_id,
                established_label,
                metadata
                    .into_iter()
                    .chain(request_values(outgoing, &established.outgoing_request)?)
                    .chain(request_values(incoming, &established.incoming_request)?),
            )))?;
        }
    }
    if !cs.ignored.is_empty() {
        // Per-sender ignore (= block, reversible — local-only), keyed by bare
        // `(wallet_id, owner_id, sender_id)`. Suppresses ALL of the sender's
        // incoming requests (including rotated, bumped-accountReference ones);
        // the sync ingest path consults this table before surfacing a received
        // request. Insert is idempotent — re-ignoring an already-ignored sender
        // is a no-op rather than an error.
        let mut stmt = tx.prepare_cached(
            "INSERT INTO ignored_senders (wallet_id, owner_id, sender_id) \
             VALUES (?1, ?2, ?3) \
             ON CONFLICT(wallet_id, owner_id, sender_id) DO NOTHING",
        )?;
        for (owner_id, sender_id) in &cs.ignored {
            stmt.execute(params![
                wallet_id.as_slice(),
                owner_id.as_slice(),
                sender_id.as_slice(),
            ])?;
        }
    }
    if !cs.unignored.is_empty() {
        // Un-ignore tombstone: delete the row so the sender's requests resurface
        // on the next sweep. Deleting a non-existent row is a harmless no-op.
        let mut stmt = tx.prepare_cached(
            "DELETE FROM ignored_senders \
             WHERE wallet_id = ?1 AND owner_id = ?2 AND sender_id = ?3",
        )?;
        for (owner_id, sender_id) in &cs.unignored {
            stmt.execute(params![
                wallet_id.as_slice(),
                owner_id.as_slice(),
                sender_id.as_slice(),
            ])?;
        }
    }
    Ok(())
}

/// Build a [`ContactsRecords`] for one wallet from the unified
/// `contacts` table, bucketing rows by `state`.
///
/// A row that cannot be read — a malformed request or blob, an unknown
/// state, or a pending row missing the request its state requires — is
/// routed through `ctx`: fatal under
/// [`LoadPolicy::Strict`](crate::LoadPolicy::Strict), skipped and counted at
/// [`LoadSite::ContactRow`] under `Recovery`. A contact carries no funds, so
/// losing one costs a contact rather than a balance; that is what makes the
/// row a legitimate unit to skip, where a balance-bearing row would have to
/// take its whole wallet down.
///
/// A non-32-byte id stays fatal in both policies: it is structural, not a
/// payload the reader can decline.
pub(crate) fn load_state(
    conn: &Connection,
    wallet_id: &WalletId,
    ctx: &LoadCtx,
) -> Result<ContactsRecords, WalletStorageError> {
    let mut state = ContactsRecords::default();

    // Result columns: 10 fixed ones, then each side's request columns.
    const OUTGOING_FIRST: usize = 10;
    const INCOMING_FIRST: usize = OUTGOING_FIRST + REQUEST_COLUMN_COUNT;
    let mut stmt = conn.prepare(&format!(
        "SELECT owner_id, contact_id, state, alias, note, is_hidden, accepted_accounts, \
                payment_channel_broken, external_account_reference, contact_shielded_address, \
                {outgoing}, {incoming} \
         FROM contacts WHERE wallet_id = ?1",
        outgoing = RequestSide::Outgoing.column_list(),
        incoming = RequestSide::Incoming.column_list(),
    ))?;
    let mut rows = stmt.query(params![wallet_id.as_slice()])?;
    while let Some(row) = rows.next()? {
        let owner: Vec<u8> = row.get(0)?;
        let contact: Vec<u8> = row.get(1)?;
        let (owner_id, contact_id) =
            decode_pair_key("contacts.owner_id", &owner, "contacts.contact_id", &contact)?;
        // Every column is read before any is interpreted, so the row's
        // decode is one all-or-nothing unit the policy can judge.
        let columns = ContactRowColumns {
            owner_id,
            contact_id,
            label: row.get(2)?,
            alias: row.get(3)?,
            note: row.get(4)?,
            is_hidden: row.get::<_, Option<i64>>(5)?.unwrap_or(0) != 0,
            accepted_accounts: row.get(6)?,
            payment_channel_broken: row.get::<_, Option<i64>>(7)?.unwrap_or(0) != 0,
            external_account_reference: row.get(8)?,
            contact_shielded_address: row.get(9)?,
            outgoing: read_request_values(row, OUTGOING_FIRST)?,
            incoming: read_request_values(row, INCOMING_FIRST)?,
        };
        if let Err(err) = bucket_contact_row(&mut state, columns) {
            ctx.tolerate(LoadSite::ContactRow, err)?;
        }
    }

    Ok(state)
}

/// One `contacts` row's columns, read but not yet interpreted.
struct ContactRowColumns {
    owner_id: Identifier,
    contact_id: Identifier,
    label: String,
    alias: Option<String>,
    note: Option<String>,
    is_hidden: bool,
    accepted_accounts: Option<Vec<u8>>,
    payment_channel_broken: bool,
    external_account_reference: Option<i64>,
    contact_shielded_address: Option<Vec<u8>>,
    outgoing: RequestValues,
    incoming: RequestValues,
}

/// File one read row into the bucket its `state` names, decoding the
/// requests that state requires. Every failure here is a property of the
/// row, which is what lets the caller decide the row's fate rather than the
/// load's.
fn bucket_contact_row(
    state: &mut ContactsRecords,
    columns: ContactRowColumns,
) -> Result<(), WalletStorageError> {
    let ContactRowColumns {
        owner_id,
        contact_id,
        label,
        alias,
        note,
        is_hidden,
        accepted_accounts,
        payment_channel_broken,
        external_account_reference,
        contact_shielded_address,
        outgoing,
        incoming,
    } = columns;

    match contact_state_from_label(&label)? {
        ContactState::Sent => {
            let request = decode_request(RequestSide::Outgoing, outgoing?)?;
            state.sent_requests.insert(
                SentContactRequestKey {
                    owner_id,
                    recipient_id: contact_id,
                },
                ContactRequestEntry { request },
            );
        }
        ContactState::Received => {
            let request = decode_request(RequestSide::Incoming, incoming?)?;
            state.incoming_requests.insert(
                ReceivedContactRequestKey {
                    owner_id,
                    sender_id: contact_id,
                },
                ContactRequestEntry { request },
            );
        }
        ContactState::Established => {
            let outgoing_request = decode_request(RequestSide::Outgoing, outgoing?)?;
            let incoming_request = decode_request(RequestSide::Incoming, incoming?)?;
            let accepted_accounts: Vec<u32> = match accepted_accounts {
                Some(bytes) => blob::decode(&bytes)?,
                None => Vec::new(),
            };
            state.established.insert(
                SentContactRequestKey {
                    owner_id,
                    recipient_id: contact_id,
                },
                EstablishedContact {
                    contact_identity_id: contact_id,
                    outgoing_request,
                    incoming_request,
                    alias,
                    note,
                    is_hidden,
                    accepted_accounts,
                    payment_channel_broken,
                    // System-derived incoming-only label; this backend has
                    // no column for it, so it restores empty until the
                    // contact's outbound account is next built.
                    contact_account_label: None,
                    // Rotation self-heal marker. `None` (a row written before
                    // the column existed, or by a backend that could not keep
                    // it) conservatively forces the next sweep to re-verify
                    // (tear down + rebuild) the external account once.
                    external_account_reference: external_account_reference
                        .map(|value| i64_to_u32("contacts.external_account_reference", value))
                        .transpose()?,
                    // What the wallet read from the incoming request when it
                    // built the external account. Restored so a restored
                    // marker, which spares that rebuild, does not leave the
                    // contact without its shielded address.
                    contact_shielded_address: contact_shielded_address
                        .map(|bytes| {
                            <[u8; 43]>::try_from(bytes.as_slice()).map_err(|_| {
                                WalletStorageError::blob_decode("contacts.contact_shielded_address")
                            })
                        })
                        .transpose()?,
                },
            );
        }
    }
    Ok(())
}

fn decode_pair_key(
    a_column: &'static str,
    a: &[u8],
    b_column: &'static str,
    b: &[u8],
) -> Result<(Identifier, Identifier), WalletStorageError> {
    let a32 = super::id32(a_column, a)?;
    let b32 = super::id32(b_column, b)?;
    Ok((Identifier::from(a32), Identifier::from(b32)))
}

/// Test-helper wrapper over [`load_state`] so this crate's integration
/// tests can assert on the hardened (fail-hard) contacts reader without
/// promoting the production surface beyond `pub(crate)`.
#[cfg(feature = "__test-helpers")]
pub fn load_state_for_test(
    conn: &Connection,
    wallet_id: &WalletId,
    ctx: &LoadCtx,
) -> Result<ContactsRecords, WalletStorageError> {
    load_state(conn, wallet_id, ctx)
}

/// Read the wallet's `ignored_senders` rows, grouped per owner identity.
///
/// This table — not the `ignored_senders` snapshot inside the identity
/// `entry_blob` — is the AUTHORITATIVE ignore record at load time: every
/// ignore INSERTs a row and every un-ignore DELETEs it transactionally,
/// while the blob is only as fresh as the last identity-entry flush.
/// An un-ignore never re-flushes the identity entry (it persists only the
/// `ContactChangeSet`), and `IdentityChangeSet::merge` UNIONs the blob's
/// ignored set across buffered snapshots — so a blob-based restore would
/// resurrect un-ignored senders, stickily (the next snapshot re-persists
/// the resurrected entry). The identity loader therefore restores the
/// ignored set from this reader and disregards the blob field.
pub(crate) fn load_ignored_senders(
    conn: &Connection,
    wallet_id: &WalletId,
) -> Result<BTreeMap<Identifier, std::collections::BTreeSet<Identifier>>, WalletStorageError> {
    let mut stmt =
        conn.prepare("SELECT owner_id, sender_id FROM ignored_senders WHERE wallet_id = ?1")?;
    let mut map: BTreeMap<Identifier, std::collections::BTreeSet<Identifier>> = BTreeMap::new();
    let mut rows = stmt.query(params![wallet_id.as_slice()])?;
    while let Some(row) = rows.next()? {
        let owner: Vec<u8> = row.get(0)?;
        let sender: Vec<u8> = row.get(1)?;
        let (owner, sender) = decode_pair_key(
            "ignored_senders.owner_id",
            &owner,
            "ignored_senders.sender_id",
            &sender,
        )?;
        map.entry(owner).or_default().insert(sender);
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// Exhaustive sample of every [`ContactState`] variant. The match
    /// arm uses no wildcard, so an added variant becomes a compile error
    /// here and forces the sample list, `contact_state_db_label`, and
    /// [`CONTACT_STATE_LABELS`] to be updated together.
    fn all_contact_state_variants() -> Vec<ContactState> {
        let variants = vec![
            ContactState::Sent,
            ContactState::Received,
            ContactState::Established,
        ];
        for v in &variants {
            match v {
                ContactState::Sent | ContactState::Received | ContactState::Established => {}
            }
        }
        variants
    }

    #[test]
    fn contact_state_labels_match_enum() {
        let from_writer: HashSet<&'static str> = all_contact_state_variants()
            .into_iter()
            .map(contact_state_db_label)
            .collect();
        let from_const: HashSet<&'static str> = CONTACT_STATE_LABELS.iter().copied().collect();
        assert_eq!(
            from_writer, from_const,
            "CONTACT_STATE_LABELS ({from_const:?}) drifted from contact_state_db_label codomain ({from_writer:?})"
        );
    }

    /// Pins the live domain to the list frozen in `V001__initial.rs`.
    ///
    /// IF THIS FAILS: do NOT edit V001's list to match. Refinery checksums a
    /// migration's rendered SQL, so changing an applied migration's body makes
    /// every database that already ran it fail to open, permanently. Append a
    /// migration rebuilding the table with the widened CHECK (the
    /// `V004__asset_lock_recovered_status.rs` pattern), then update this pin.
    #[test]
    fn contact_state_labels_frozen_in_v001() {
        assert_eq!(CONTACT_STATE_LABELS, &["sent", "received", "established"]);
    }

    /// Ignoring a sender persists one `ignored_senders` row; un-ignoring the
    /// same `(owner, sender)` deletes it. This is the local-only suppression
    /// the sync ingest path relies on — if the write/delete pairing is wrong,
    /// an ignored sender either never gets muted or stays muted forever.
    #[test]
    fn ignore_then_unignore_round_trips() {
        use crate::sqlite::migrations;
        use crate::sqlite::schema::wallets;
        use dpp::prelude::Identifier;
        use platform_wallet::wallet::platform_wallet::WalletId;
        use rusqlite::Connection;
        use std::collections::BTreeSet;

        let mut conn = Connection::open_in_memory().unwrap();
        migrations::run(&mut conn).unwrap();
        let wallet_id: WalletId = [7u8; 32];
        wallets::ensure_exists(&conn, &wallet_id).unwrap();

        let owner = Identifier::from([0xAAu8; 32]);
        let sender = Identifier::from([0xBBu8; 32]);

        let count = |conn: &Connection| -> i64 {
            conn.query_row(
                "SELECT COUNT(*) FROM ignored_senders \
                 WHERE wallet_id = ?1 AND owner_id = ?2 AND sender_id = ?3",
                params![wallet_id.as_slice(), owner.as_slice(), sender.as_slice()],
                |r| r.get(0),
            )
            .unwrap()
        };

        // Ignore → one row.
        {
            let tx = conn.transaction().unwrap();
            apply(
                &tx,
                &wallet_id,
                &ContactChangeSet {
                    ignored: BTreeSet::from([(owner, sender)]),
                    ..Default::default()
                },
            )
            .unwrap();
            tx.commit().unwrap();
        }
        assert_eq!(
            count(&conn),
            1,
            "ignore must persist the (owner, sender) row"
        );

        // Re-ignore is idempotent (ON CONFLICT DO NOTHING) → still one row.
        {
            let tx = conn.transaction().unwrap();
            apply(
                &tx,
                &wallet_id,
                &ContactChangeSet {
                    ignored: BTreeSet::from([(owner, sender)]),
                    ..Default::default()
                },
            )
            .unwrap();
            tx.commit().unwrap();
        }
        assert_eq!(count(&conn), 1, "re-ignoring the same sender is a no-op");

        // Un-ignore → row deleted.
        {
            let tx = conn.transaction().unwrap();
            apply(
                &tx,
                &wallet_id,
                &ContactChangeSet {
                    unignored: BTreeSet::from([(owner, sender)]),
                    ..Default::default()
                },
            )
            .unwrap();
            tx.commit().unwrap();
        }
        assert_eq!(count(&conn), 0, "un-ignore must delete the row");
    }
}
