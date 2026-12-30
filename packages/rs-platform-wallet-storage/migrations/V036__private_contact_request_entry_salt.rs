//! Add `private_contact_requests_v2.entry_salt` and `payload_hash`: the clear
//! salt of the entry a DashPay contact request through a key exchange came in,
//! 16 bytes, and the SHA-256 of what the entry opened to.
//!
//! Both parties of an exchange can write a request in either direction. The
//! salt, which only its writer can compute from the entry's place and that
//! hash, is what tells a request the identity sent from one the other party
//! wrote for it.
//!
//! Requests stored before have neither, so none of them could be told apart.
//! They are deleted with the cursors and counters of their type, those of
//! DashPay's contract alone, and the next sync reads them again from the
//! network, with both. The exchanges stay, and so do the contacts and contact
//! requests made of them.

pub fn migration() -> String {
    "\
DELETE FROM private_contact_requests_v2;
DELETE FROM key_exchange_channel_counters
    WHERE contract_id = x'a2a1b4ac6fef22ea2a1a68e8123644b357875f6b412c18109281c146e7b271bc'
        AND document_type_name = 'privateContactRequestV2';
DELETE FROM exchange_document_cursors
    WHERE contract_id = x'a2a1b4ac6fef22ea2a1a68e8123644b357875f6b412c18109281c146e7b271bc'
        AND document_type_name = 'privateContactRequestV2';

ALTER TABLE private_contact_requests_v2 ADD COLUMN entry_salt BLOB
    CHECK (entry_salt IS NOT NULL AND typeof(entry_salt) = 'blob' AND length(entry_salt) = 16);
ALTER TABLE private_contact_requests_v2 ADD COLUMN payload_hash BLOB
    CHECK (payload_hash IS NOT NULL AND typeof(payload_hash) = 'blob' AND length(payload_hash) = 32);
"
    .to_string()
}
