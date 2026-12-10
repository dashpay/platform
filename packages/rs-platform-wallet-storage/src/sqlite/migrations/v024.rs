//! Move every stored contact request from its bincode record into the
//! columns V024 adds.
//!
//! This step is history: it names the columns V024 created and binds the
//! fields the record had, and must keep doing so whatever `ContactRequest`
//! and the live `contacts` reader and writer become. It shares nothing with
//! them.

use dpp::identity::TimestampMillis;
use dpp::prelude::{CoreBlockHeight, Identifier};
use rusqlite::types::{Value, ValueRef};
use rusqlite::{params_from_iter, Transaction};

use crate::sqlite::config::LoadPolicy;
use crate::sqlite::error::WalletStorageError;
use crate::sqlite::schema::blob;
use crate::sqlite::util::safe_cast::u64_to_i64;

/// A contact request as `contacts.outgoing_request` and
/// `contacts.incoming_request` held it before V024: a positional bincode
/// record. Do not edit the field order: it is the shape of every record this
/// migration reads. Nothing writes it any more.
#[derive(serde::Serialize, serde::Deserialize)]
struct LegacyContactRequest {
    sender_id: Identifier,
    recipient_id: Identifier,
    sender_key_index: u32,
    recipient_key_index: u32,
    account_reference: u32,
    encrypted_account_label: Option<Vec<u8>>,
    encrypted_public_key: Vec<u8>,
    auto_accept_proof: Option<Vec<u8>>,
    core_height_created_at: CoreBlockHeight,
    created_at: TimestampMillis,
}

// Test-only: production never writes the record, but fixtures of databases
// older than V024 have to hold the bytes their writer produced. PUBLIC
// material only, like the request it mirrors.
#[cfg(any(test, feature = "__test-helpers"))]
crate::sqlite::schema::blob::impl_persistable_blob!(LegacyContactRequest);

/// The bytes a writer older than V024 stored for `request`, for fixtures of
/// such databases. The record has no `encrypted_shielded_address`.
#[cfg(any(test, feature = "__test-helpers"))]
pub fn encode_legacy_contact_request(
    request: &platform_wallet::wallet::identity::ContactRequest,
) -> Result<Vec<u8>, WalletStorageError> {
    blob::encode(&LegacyContactRequest {
        sender_id: request.sender_id,
        recipient_id: request.recipient_id,
        sender_key_index: request.sender_key_index,
        recipient_key_index: request.recipient_key_index,
        account_reference: request.account_reference,
        encrypted_account_label: request.encrypted_account_label.clone(),
        encrypted_public_key: request.encrypted_public_key.clone(),
        auto_accept_proof: request.auto_accept_proof.clone(),
        core_height_created_at: request.core_height_created_at,
        created_at: request.created_at,
    })
}

/// The columns a record's fields move to, without the side prefix, in the
/// order [`record_values`] binds them. `encrypted_shielded_address` is not
/// among them: no record has it, so its column stays NULL.
const RECORD_FIELD_COLUMNS: [&str; 10] = [
    "sender_id",
    "recipient_id",
    "sender_key_index",
    "recipient_key_index",
    "account_reference",
    "encrypted_account_label",
    "encrypted_public_key",
    "auto_accept_proof",
    "core_height_created_at",
    "created_at",
];

fn optional_blob(bytes: Option<Vec<u8>>) -> Value {
    bytes.map_or(Value::Null, Value::Blob)
}

/// A record's fields, in [`RECORD_FIELD_COLUMNS`] order.
fn record_values(record: LegacyContactRequest) -> Result<[Value; 10], WalletStorageError> {
    Ok([
        Value::Blob(record.sender_id.to_vec()),
        Value::Blob(record.recipient_id.to_vec()),
        Value::Integer(i64::from(record.sender_key_index)),
        Value::Integer(i64::from(record.recipient_key_index)),
        Value::Integer(i64::from(record.account_reference)),
        optional_blob(record.encrypted_account_label),
        Value::Blob(record.encrypted_public_key),
        optional_blob(record.auto_accept_proof),
        Value::Integer(i64::from(record.core_height_created_at)),
        Value::Integer(u64_to_i64("contacts.created_at", record.created_at)?),
    ])
}

/// Move every stored request record into its side's columns and empty the
/// record column it came from.
///
/// A record that does not decode fails the migration under
/// [`LoadPolicy::Strict`]. Under [`LoadPolicy::Recovery`] it is logged and
/// left where it is: its columns stay NULL, so the row reads as one missing
/// that request — the same row the reader already skips under that policy —
/// and its stored bytes are unchanged.
pub(super) fn convert_requests(
    tx: &Transaction<'_>,
    policy: LoadPolicy,
) -> Result<(), WalletStorageError> {
    for (side, record_column) in [
        ("outgoing", "outgoing_request"),
        ("incoming", "incoming_request"),
    ] {
        // One record per query, so memory holds one at a time and no SELECT
        // is open while its row is updated. A skipped record keeps its
        // column set, which is why the walk advances by rowid.
        let mut select = tx.prepare(&format!(
            "SELECT rowid, {record_column} FROM contacts \
             WHERE rowid >= ?1 AND {record_column} IS NOT NULL ORDER BY rowid LIMIT 1"
        ))?;
        let assignments = RECORD_FIELD_COLUMNS
            .iter()
            .enumerate()
            .map(|(index, column)| format!("{side}_{column} = ?{}", index + 2))
            .collect::<Vec<_>>()
            .join(", ");
        let mut update = tx.prepare(&format!(
            "UPDATE contacts SET {assignments}, {record_column} = NULL WHERE rowid = ?1"
        ))?;

        let mut next_rowid = i64::MIN;
        loop {
            let (rowid, values) = {
                let mut rows = select.query([next_rowid])?;
                let Some(row) = rows.next()? else { break };
                // Read by storage class: a value that is not a BLOB is the
                // record's fault, not the migration's.
                let values = match row.get_ref(1)? {
                    ValueRef::Blob(bytes) => {
                        blob::decode::<LegacyContactRequest>(bytes).and_then(record_values)
                    }
                    _ => Err(WalletStorageError::blob_decode(
                        "contacts request record is not a BLOB",
                    )),
                };
                (row.get::<_, i64>(0)?, values)
            };
            match (values, policy) {
                (Ok(values), _) => {
                    update.execute(params_from_iter(
                        std::iter::once(Value::Integer(rowid)).chain(values),
                    ))?;
                }
                (Err(error), LoadPolicy::Strict) => return Err(error),
                (Err(error), LoadPolicy::Recovery) => {
                    tracing::warn!(rowid, record_column, %error,
                        "V024 skipped an unreadable contact request; its stored bytes are unchanged");
                }
            }
            let Some(next) = rowid.checked_add(1) else {
                break;
            };
            next_rowid = next;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use rusqlite::{params, Connection};

    use platform_wallet::wallet::identity::ContactRequest;

    use super::*;
    use crate::sqlite::migrations;

    fn request(sender: u8, recipient: u8) -> ContactRequest {
        ContactRequest {
            sender_id: Identifier::from([sender; 32]),
            recipient_id: Identifier::from([recipient; 32]),
            sender_key_index: 3,
            recipient_key_index: 4,
            account_reference: 5,
            encrypted_account_label: None,
            encrypted_public_key: vec![0x07; 96],
            auto_accept_proof: None,
            core_height_created_at: 200,
            created_at: 1_700_000_000_000,
            encrypted_shielded_address: None,
            kem_ciphertext: None,
            sender_recovery: None,
        }
    }

    /// Under recovery the row gets the request the migration could read, and
    /// the record it could not read stays where it was.
    #[test]
    fn should_skip_a_contact_request_record_it_cannot_read_under_recovery() {
        let wallet = [0x63u8; 32];
        let mut conn = Connection::open_in_memory().unwrap();
        migrations::runner()
            .set_target(refinery::Target::Version(23))
            .run(&mut conn)
            .unwrap();
        conn.execute(
            "INSERT INTO wallets (wallet_id, network, birth_height) VALUES (?1, 'testnet', 0)",
            params![wallet.as_slice()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO contacts \
                 (wallet_id, owner_id, contact_id, state, outgoing_request, incoming_request) \
             VALUES (?1, ?2, ?3, 'established', X'00', ?4)",
            params![
                wallet.as_slice(),
                &[1u8; 32][..],
                &[2u8; 32][..],
                encode_legacy_contact_request(&request(2, 1)).unwrap(),
            ],
        )
        .unwrap();

        migrations::run_for_open(&mut conn, LoadPolicy::Recovery).unwrap();

        type Cell = Option<Vec<u8>>;
        let (outgoing, incoming, outgoing_record, incoming_record): (Cell, Cell, Cell, Cell) = conn
            .query_row(
                "SELECT outgoing_sender_id, incoming_sender_id, \
                        outgoing_request, incoming_request FROM contacts",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(outgoing, None);
        assert_eq!(outgoing_record, Some(vec![0x00]));
        assert_eq!(incoming, Some(vec![2; 32]));
        assert_eq!(incoming_record, None);
    }
}
