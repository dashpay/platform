//! Give a contact request its two hybrid columns.
//!
//! A hybrid contact request (a DashPay `contactRequestV2` document, protocol
//! version 16) carries `kemCiphertext`, the ciphertext its key comes from,
//! and `senderRecovery`, what its sender reads it again with, sealed to the
//! sender. Both are bytes of the public document. `ContactRequest` holds
//! them as `kem_ciphertext` and `sender_recovery`, and a request stored
//! without them cannot be read again, so each side gains the two columns,
//! as `outgoing_<field>` and `incoming_<field>` like the columns of V024.
//!
//! Both are nullable and stay NULL for a classical request, which is every
//! request stored before this migration.
//!
//! Purely additive: no stored row changes.
pub fn migration() -> String {
    let mut sql = String::new();
    for side in ["outgoing", "incoming"] {
        for field in ["kem_ciphertext", "sender_recovery"] {
            sql.push_str(&format!(
                "ALTER TABLE contacts ADD COLUMN {side}_{field} BLOB;\n"
            ));
        }
    }
    sql
}
