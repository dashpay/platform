//! Move every stored contact request from its bincode record into the
//! columns V024 adds.

use dpp::identity::TimestampMillis;
use dpp::prelude::{CoreBlockHeight, Identifier};
use platform_wallet::wallet::identity::ContactRequest;
use rusqlite::types::Value;
use rusqlite::{params_from_iter, Transaction};

use crate::sqlite::config::LoadPolicy;
use crate::sqlite::error::WalletStorageError;
use crate::sqlite::schema::blob;
use crate::sqlite::schema::contacts::{request_values, RequestSide};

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

impl From<LegacyContactRequest> for ContactRequest {
    fn from(request: LegacyContactRequest) -> Self {
        Self {
            sender_id: request.sender_id,
            recipient_id: request.recipient_id,
            sender_key_index: request.sender_key_index,
            recipient_key_index: request.recipient_key_index,
            account_reference: request.account_reference,
            encrypted_account_label: request.encrypted_account_label,
            encrypted_public_key: request.encrypted_public_key,
            auto_accept_proof: request.auto_accept_proof,
            core_height_created_at: request.core_height_created_at,
            created_at: request.created_at,
            // The record predates the field.
            encrypted_shielded_address: None,
        }
    }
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
    request: &ContactRequest,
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

/// Decode every stored request record into its side's columns.
///
/// A record that does not decode fails the migration under
/// [`LoadPolicy::Strict`]. Under [`LoadPolicy::Recovery`] it is logged and
/// its columns stay NULL, so the row reads as one missing that request — the
/// same row the reader already skips under that policy.
pub(super) fn convert_requests(
    tx: &Transaction<'_>,
    policy: LoadPolicy,
) -> Result<(), WalletStorageError> {
    for (side, record_column) in [
        (RequestSide::Outgoing, "outgoing_request"),
        (RequestSide::Incoming, "incoming_request"),
    ] {
        // Read every record before writing any: no SELECT is open while the
        // rows it walks are updated. A value that is not a BLOB is kept as
        // it is and refused below with the rest of the row.
        let records: Vec<(i64, Value)> = tx
            .prepare(&format!(
                "SELECT rowid, {record_column} FROM contacts \
                 WHERE {record_column} IS NOT NULL ORDER BY rowid"
            ))?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?;

        let assignments = side
            .columns()
            .iter()
            .enumerate()
            .map(|(index, column)| format!("{column} = ?{}", index + 2))
            .collect::<Vec<_>>()
            .join(", ");
        let mut update = tx.prepare(&format!(
            "UPDATE contacts SET {assignments} WHERE rowid = ?1"
        ))?;

        for (rowid, record) in records {
            let values = match record {
                Value::Blob(bytes) => blob::decode::<LegacyContactRequest>(&bytes),
                _ => Err(WalletStorageError::blob_decode(
                    "contacts request record is not a BLOB",
                )),
            }
            .and_then(|request| request_values(side, &request.into()));
            match (values, policy) {
                (Ok(values), _) => {
                    update.execute(params_from_iter(
                        std::iter::once(Value::Integer(rowid)).chain(values),
                    ))?;
                }
                (Err(error), LoadPolicy::Strict) => return Err(error),
                (Err(error), LoadPolicy::Recovery) => {
                    tracing::warn!(rowid, record_column, %error,
                        "V024 skipped an unreadable contact request; the row keeps no request on that side");
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use rusqlite::{params, Connection};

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
        }
    }

    /// Under recovery the row keeps the request the migration could read and
    /// none on the side it could not.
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

        let (outgoing, incoming): (Option<Vec<u8>>, Option<Vec<u8>>) = conn
            .query_row(
                "SELECT outgoing_sender_id, incoming_sender_id FROM contacts",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(outgoing, None);
        assert_eq!(incoming, Some(vec![2; 32]));
    }
}
