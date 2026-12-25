//! Key `dpns_name_states` by identity as well as by document.
//!
//! A name that moves between two identities of one wallet has a row for each:
//! `sold` or `transferred` on the identity it left, `owned` on the one that
//! holds it. Under the old `(wallet_id, document_id)` key the second row
//! replaced the first. Every stored row is copied as it is; a row that was
//! already replaced is gone and cannot be rebuilt from this table.

pub fn migration() -> String {
    "\
CREATE TABLE dpns_name_states_new (
    wallet_id BLOB NOT NULL,
    document_id BLOB NOT NULL,
    identity_id BLOB NOT NULL,
    label TEXT NOT NULL,
    normalized_label TEXT NOT NULL,
    normalized_parent_domain TEXT NOT NULL,
    price INTEGER CHECK (price IS NULL OR price >= 0),
    status TEXT NOT NULL CHECK (status IN ('owned', 'sold', 'transferred')),
    counterparty_id BLOB,
    created_at_ms INTEGER,
    updated_at_ms INTEGER,
    transferred_at_ms INTEGER,
    last_synced_at_ms INTEGER NOT NULL,
    PRIMARY KEY (wallet_id, identity_id, document_id),
    CHECK ((status = 'owned') = (counterparty_id IS NULL)),
    FOREIGN KEY (wallet_id) REFERENCES wallets(wallet_id) ON DELETE CASCADE
);

-- A row whose wallet was deleted while foreign keys were off is unreachable,
-- and copying it would abort the migration (see V014).
INSERT INTO dpns_name_states_new
    (wallet_id, document_id, identity_id, label, normalized_label,
     normalized_parent_domain, price, status, counterparty_id,
     created_at_ms, updated_at_ms, transferred_at_ms, last_synced_at_ms)
SELECT wallet_id, document_id, identity_id, label, normalized_label,
       normalized_parent_domain, price, status, counterparty_id,
       created_at_ms, updated_at_ms, transferred_at_ms, last_synced_at_ms
FROM dpns_name_states
WHERE wallet_id IN (SELECT wallet_id FROM wallets);

DROP TABLE dpns_name_states;
ALTER TABLE dpns_name_states_new RENAME TO dpns_name_states;"
        .to_owned()
}
