//! Give a contact request its key exchange column.
//!
//! A contact request that names a key exchange (a DashPay `contactRequestV2`
//! document, protocol version 16) carries `keyExchangeId`, the id of the
//! `keyExchange` document its key comes from. `ContactRequest` holds it as
//! `key_exchange_id`, and a request stored without it cannot be read again,
//! so each side gains the column, as `outgoing_key_exchange_id` and
//! `incoming_key_exchange_id` like the columns of V024.
//!
//! It is nullable and stays NULL for a classical request, which is every
//! request stored before this migration.
//!
//! Purely additive: no stored row changes.
pub fn migration() -> String {
    let mut sql = String::new();
    for side in ["outgoing", "incoming"] {
        sql.push_str(&format!(
            "ALTER TABLE contacts ADD COLUMN {side}_key_exchange_id BLOB;\n"
        ));
    }
    sql
}
