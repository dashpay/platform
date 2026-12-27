//! Store a contact request one column per field.
//!
//! `contacts.outgoing_request` and `contacts.incoming_request` held each
//! request as a positional bincode record, so a field added to
//! `ContactRequest` stopped every record already stored from decoding. Each
//! field gets a column instead, as `outgoing_<field>` and `incoming_<field>`,
//! and a field the type gains later is one more `ADD COLUMN`.
//!
//! `encrypted_shielded_address` is the field that prompted the change (the
//! DashPay v3 `encryptedShieldedAddress` of a contact request); no stored
//! record has it.
//!
//! All columns are nullable: a pending row holds one request, not both. The
//! typed step that follows this SQL (`migrations::v024`) moves each stored
//! record into the columns and empties the record column it came from.
//! `outgoing_request` and `incoming_request` stay in the table and hold only
//! a record that step could not decode; nothing reads or writes them after
//! this migration.
pub fn migration() -> String {
    let mut sql = String::new();
    for side in ["outgoing", "incoming"] {
        for (field, sql_type) in [
            ("sender_id", "BLOB"),
            ("recipient_id", "BLOB"),
            ("sender_key_index", "INTEGER"),
            ("recipient_key_index", "INTEGER"),
            ("account_reference", "INTEGER"),
            ("encrypted_account_label", "BLOB"),
            ("encrypted_public_key", "BLOB"),
            ("auto_accept_proof", "BLOB"),
            ("core_height_created_at", "INTEGER"),
            ("created_at", "INTEGER"),
            ("encrypted_shielded_address", "BLOB"),
        ] {
            sql.push_str(&format!(
                "ALTER TABLE contacts ADD COLUMN {side}_{field} {sql_type};\n"
            ));
        }
    }
    sql
}
