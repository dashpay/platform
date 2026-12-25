//! Add the `key_exchange_cursors` and `key_exchanges` tables: what each of
//! the wallet's identities knows of the key exchanges (protocol
//! version 16, the key exchange system contract's `keyExchange` type).
//!
//! `key_exchange_cursors` holds, per identity and bucket, the position of the
//! next entry to read. It is only ever moved forward, once a proved page has
//! been processed; an identity with no row for a bucket reads it from 0.
//!
//! `key_exchanges` holds the exchanges an identity opened and checked, one
//! row per owner, initiator and exchange id (the id is derived from the
//! exchange's shared key, so a second entry under it is the same exchange
//! and the first row stays). It keeps what the entry names, where the entry
//! is, and the shared key wrapped (`wrapped_secret`, 61 bytes: ChaCha20-Poly1305
//! under the wallet's wrapping key, which the host keeps in its secure store),
//! never the key in the clear and never the entry's bytes. A row is replaced
//! only by a wrap of the same key under a new wrapping key.
//!
//! Both hang off `identities` and go with the identity: the foreign key is a
//! single `NOT NULL` column, so the cascade is never dormant.
//!
//! And what reading the documents written under the exchanges keeps, none of
//! it a key that opens anything:
//!
//! - `key_exchange_read_heights`: per identity, the height its exchanges are
//!   read to (the proved height of the counts of the last key exchange sync
//!   that read every entry they counted in its buckets). Only moved forward;
//!   an identity with no row judges no document written under an exchange.
//! - `key_exchange_tag_keys`: per kept exchange, per use (a contract and one
//!   of its document types) and per writer (one of its two parties), the tag
//!   key that recognises that writer's entries and opens none.
//! - `key_exchange_channel_counters`: per tag key and bucket, the highest
//!   counter opened. Only moved forward.
//! - `exchange_document_cursors`: per identity, contract, document type and
//!   bucket, the position of the next entry to read. Only moved forward.
//! - `private_contact_requests_v2`: the DashPay contact requests through a key
//!   exchange an identity opened, by bucket and position, each with the
//!   exchange and the writer it came under: the request's fields, or, for an
//!   entry that opened but is not a request the type takes, why
//!   (`rejected_reason`) and no field; and the SHA-256 of the entry, one per
//!   identity, so a byte-identical copy appended later is not kept again.
//!
//! The first and the cursors hang off `identities`; the tag keys and the
//! requests off the exchange they are of, and the counters off their tag key,
//! so all go with the identity.
//!
//! Purely additive: an upgraded database starts with no exchange, and its
//! identities read every bucket from 0.

pub fn migration() -> String {
    "\
CREATE TABLE key_exchange_cursors (
    identity_id BLOB NOT NULL CHECK (typeof(identity_id) = 'blob' AND length(identity_id) = 32),
    bucket INTEGER NOT NULL CHECK (bucket BETWEEN 0 AND 255),
    next_position INTEGER NOT NULL CHECK (next_position >= 0),
    PRIMARY KEY (identity_id, bucket),
    FOREIGN KEY (identity_id) REFERENCES identities(identity_id) ON DELETE CASCADE
);

CREATE TABLE key_exchanges (
    owner_id BLOB NOT NULL CHECK (typeof(owner_id) = 'blob' AND length(owner_id) = 32),
    initiator_id BLOB NOT NULL CHECK (typeof(initiator_id) = 'blob' AND length(initiator_id) = 32),
    exchange_id BLOB NOT NULL CHECK (typeof(exchange_id) = 'blob' AND length(exchange_id) = 32),
    recipient_id BLOB NOT NULL CHECK (typeof(recipient_id) = 'blob' AND length(recipient_id) = 32),
    initiator_key_id INTEGER NOT NULL CHECK (initiator_key_id >= 0),
    recipient_key_id INTEGER NOT NULL CHECK (recipient_key_id >= 0),
    bucket INTEGER NOT NULL CHECK (bucket BETWEEN 0 AND 255),
    position INTEGER NOT NULL CHECK (position >= 0),
    block_height INTEGER NOT NULL CHECK (block_height >= 0),
    block_time_ms INTEGER NOT NULL CHECK (block_time_ms >= 0),
    wrapped_secret BLOB NOT NULL CHECK (typeof(wrapped_secret) = 'blob' AND length(wrapped_secret) = 61),
    PRIMARY KEY (owner_id, initiator_id, exchange_id),
    CHECK (owner_id = initiator_id OR owner_id = recipient_id),
    CHECK (initiator_id <> recipient_id),
    FOREIGN KEY (owner_id) REFERENCES identities(identity_id) ON DELETE CASCADE
);

CREATE TABLE key_exchange_read_heights (
    identity_id BLOB NOT NULL PRIMARY KEY CHECK (typeof(identity_id) = 'blob' AND length(identity_id) = 32),
    exchanges_read_to INTEGER NOT NULL CHECK (exchanges_read_to >= 0),
    FOREIGN KEY (identity_id) REFERENCES identities(identity_id) ON DELETE CASCADE
);

CREATE TABLE key_exchange_tag_keys (
    owner_id BLOB NOT NULL CHECK (typeof(owner_id) = 'blob' AND length(owner_id) = 32),
    initiator_id BLOB NOT NULL CHECK (typeof(initiator_id) = 'blob' AND length(initiator_id) = 32),
    exchange_id BLOB NOT NULL CHECK (typeof(exchange_id) = 'blob' AND length(exchange_id) = 32),
    contract_id BLOB NOT NULL CHECK (typeof(contract_id) = 'blob' AND length(contract_id) = 32),
    document_type_name TEXT NOT NULL CHECK (typeof(document_type_name) = 'text' AND length(document_type_name) BETWEEN 1 AND 64),
    writer_id BLOB NOT NULL CHECK (typeof(writer_id) = 'blob' AND length(writer_id) = 32),
    tag_key BLOB NOT NULL CHECK (typeof(tag_key) = 'blob' AND length(tag_key) = 32),
    PRIMARY KEY (owner_id, initiator_id, exchange_id, contract_id, document_type_name, writer_id),
    FOREIGN KEY (owner_id, initiator_id, exchange_id)
        REFERENCES key_exchanges(owner_id, initiator_id, exchange_id) ON DELETE CASCADE
);

CREATE TABLE key_exchange_channel_counters (
    owner_id BLOB NOT NULL CHECK (typeof(owner_id) = 'blob' AND length(owner_id) = 32),
    initiator_id BLOB NOT NULL CHECK (typeof(initiator_id) = 'blob' AND length(initiator_id) = 32),
    exchange_id BLOB NOT NULL CHECK (typeof(exchange_id) = 'blob' AND length(exchange_id) = 32),
    contract_id BLOB NOT NULL CHECK (typeof(contract_id) = 'blob' AND length(contract_id) = 32),
    document_type_name TEXT NOT NULL CHECK (typeof(document_type_name) = 'text' AND length(document_type_name) BETWEEN 1 AND 64),
    writer_id BLOB NOT NULL CHECK (typeof(writer_id) = 'blob' AND length(writer_id) = 32),
    bucket INTEGER NOT NULL CHECK (bucket BETWEEN 0 AND 255),
    highest_opened INTEGER NOT NULL CHECK (highest_opened >= 0),
    PRIMARY KEY (owner_id, initiator_id, exchange_id, contract_id, document_type_name, writer_id, bucket),
    FOREIGN KEY (owner_id, initiator_id, exchange_id, contract_id, document_type_name, writer_id)
        REFERENCES key_exchange_tag_keys(owner_id, initiator_id, exchange_id, contract_id, document_type_name, writer_id)
        ON DELETE CASCADE
);

CREATE TABLE exchange_document_cursors (
    owner_id BLOB NOT NULL CHECK (typeof(owner_id) = 'blob' AND length(owner_id) = 32),
    contract_id BLOB NOT NULL CHECK (typeof(contract_id) = 'blob' AND length(contract_id) = 32),
    document_type_name TEXT NOT NULL CHECK (typeof(document_type_name) = 'text' AND length(document_type_name) BETWEEN 1 AND 64),
    bucket INTEGER NOT NULL CHECK (bucket BETWEEN 0 AND 65535),
    next_position INTEGER NOT NULL CHECK (next_position >= 0),
    PRIMARY KEY (owner_id, contract_id, document_type_name, bucket),
    FOREIGN KEY (owner_id) REFERENCES identities(identity_id) ON DELETE CASCADE
);

CREATE TABLE private_contact_requests_v2 (
    owner_id BLOB NOT NULL CHECK (typeof(owner_id) = 'blob' AND length(owner_id) = 32),
    bucket INTEGER NOT NULL CHECK (bucket BETWEEN 0 AND 65535),
    position INTEGER NOT NULL CHECK (position >= 0),
    initiator_id BLOB NOT NULL CHECK (typeof(initiator_id) = 'blob' AND length(initiator_id) = 32),
    exchange_id BLOB NOT NULL CHECK (typeof(exchange_id) = 'blob' AND length(exchange_id) = 32),
    writer_id BLOB NOT NULL CHECK (typeof(writer_id) = 'blob' AND length(writer_id) = 32),
    counter INTEGER NOT NULL CHECK (counter >= 0),
    block_height INTEGER NOT NULL CHECK (block_height >= 0),
    block_time_ms INTEGER NOT NULL CHECK (block_time_ms >= 0),
    account_reference INTEGER CHECK (account_reference BETWEEN 0 AND 4294967295),
    address_roots BLOB CHECK (address_roots IS NULL OR (typeof(address_roots) = 'blob' AND length(address_roots) = 512)),
    account_label TEXT CHECK (account_label IS NULL OR typeof(account_label) = 'text'),
    auto_accept_proof BLOB CHECK (auto_accept_proof IS NULL OR typeof(auto_accept_proof) = 'blob'),
    shielded_address BLOB CHECK (shielded_address IS NULL OR (typeof(shielded_address) = 'blob' AND length(shielded_address) = 43)),
    rejected_reason TEXT CHECK (rejected_reason IS NULL OR typeof(rejected_reason) = 'text'),
    entry_hash BLOB NOT NULL CHECK (typeof(entry_hash) = 'blob' AND length(entry_hash) = 32),
    PRIMARY KEY (owner_id, bucket, position),
    UNIQUE (owner_id, entry_hash),
    CHECK (
        (rejected_reason IS NULL AND account_reference IS NOT NULL AND address_roots IS NOT NULL)
        OR (rejected_reason IS NOT NULL AND account_reference IS NULL AND address_roots IS NULL
            AND account_label IS NULL AND auto_accept_proof IS NULL AND shielded_address IS NULL)
    ),
    FOREIGN KEY (owner_id, initiator_id, exchange_id)
        REFERENCES key_exchanges(owner_id, initiator_id, exchange_id) ON DELETE CASCADE
);
"
    .to_string()
}
