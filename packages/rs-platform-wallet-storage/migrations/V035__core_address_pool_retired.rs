//! Add `core_address_pool_retired`: the pool a DashPay contact's outbound
//! account had under a payment key the contact has since replaced.
//!
//! The account keeps its key in `core_address_pool` when the contact replaces
//! their xpub, so the new pool needs the indices the old rows hold. The old
//! rows move here in the round that registers the new xpub
//! (`core_pool::retire_replaced_pools`), keyed by the xpub they derive from.
//! They stay the contact's addresses: a payment to one is not the wallet's own
//! money. Nothing payable is built from them.
//!
//! `IF NOT EXISTS`, and the columns exactly as they are: a downstream build
//! created this table and index before this migration existed, and its files
//! keep their rows.
//!
//! Purely additive: any other upgraded database starts with no retired rows.

pub fn migration() -> String {
    "\
CREATE TABLE IF NOT EXISTS core_address_pool_retired (
    wallet_id BLOB NOT NULL,
    account_type TEXT NOT NULL,
    account_index INTEGER NOT NULL,
    key_class INTEGER NOT NULL DEFAULT 0,
    user_identity_id BLOB NOT NULL DEFAULT (zeroblob(32)),
    friend_identity_id BLOB NOT NULL DEFAULT (zeroblob(32)),
    -- The BIP32 serialization of the xpub these rows were derived from.
    account_xpub BLOB NOT NULL,
    pool_type INTEGER NOT NULL CHECK (pool_type IN (0, 1, 2, 3)),
    address_index INTEGER NOT NULL,
    script BLOB NOT NULL,
    used INTEGER NOT NULL DEFAULT 0 CHECK (used IN (0, 1)),
    public_key BLOB NULL,
    key_type INTEGER NULL CHECK (key_type IS NULL OR key_type IN (0, 1, 2)),
    retired_at INTEGER NOT NULL DEFAULT (unixepoch()),
    PRIMARY KEY (wallet_id, account_type, account_index, key_class, user_identity_id,
                 friend_identity_id, account_xpub, pool_type, address_index),
    FOREIGN KEY (wallet_id) REFERENCES wallets(wallet_id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_core_address_pool_retired_script
    ON core_address_pool_retired(wallet_id, script);
"
    .to_string()
}
