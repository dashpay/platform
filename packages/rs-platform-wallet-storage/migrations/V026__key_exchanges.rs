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
"
    .to_string()
}
