//! Add the `core_credit_key_evidence` table for asset-lock credit-key
//! ownership evidence.
//!
//! Keyed by `(wallet_id, script_pubkey)` rather than derivation index so
//! sparse credit-key observations stay decoupled from `core_address_pool`'s
//! derivation-budget and one-time-key restoration invariants. Carries
//! monotonic `state` (`0` = available, `1` = reserved with `reserved_at`,
//! `2` = used), optional typed public key material (nullable for script-only
//! owned addresses), and the account/pool coordinates needed to overlay
//! in-window state back into restored pools on load.
//!
//! Purely additive: no data backfill is possible from history because prior
//! databases did not persist credit keys outside `core_address_pool`, and
//! `core_transactions` records only each credit's `script_pubkey`, not
//! whether the wallet owns it.
//!
//! Known limitation: a separate `Used` or `Reserved` update written before
//! the first write that records the script as a credit key is not retained
//! because it matches no existing evidence row; the live wallet emits the
//! key first and state flips later, and a merged changeset keeps the state.

pub fn migration() -> String {
    "\
CREATE TABLE core_credit_key_evidence (
    wallet_id BLOB NOT NULL,
    script_pubkey BLOB NOT NULL CHECK (length(script_pubkey) > 0),
    account_type TEXT NOT NULL,
    account_index INTEGER NOT NULL,
    key_class INTEGER NOT NULL DEFAULT 0,
    user_identity_id BLOB NOT NULL DEFAULT (zeroblob(32)),
    friend_identity_id BLOB NOT NULL DEFAULT (zeroblob(32)),
    pool_type INTEGER NOT NULL CHECK (pool_type IN (0, 1, 2, 3)),
    address_index INTEGER NOT NULL CHECK (typeof(address_index) = 'integer' AND address_index BETWEEN 0 AND 2147483647),
    public_key BLOB,
    key_type INTEGER CHECK (key_type IS NULL OR key_type IN (0, 1, 2)),
    state INTEGER NOT NULL DEFAULT 0 CHECK (state IN (0, 1, 2)),
    reserved_at INTEGER,
    PRIMARY KEY (wallet_id, script_pubkey),
    CHECK ((public_key IS NULL) = (key_type IS NULL)),
    CHECK ((state = 1) = (reserved_at IS NOT NULL)),
    FOREIGN KEY (wallet_id) REFERENCES wallets(wallet_id) ON DELETE CASCADE
);

CREATE INDEX idx_core_credit_key_evidence_pool
    ON core_credit_key_evidence(
        wallet_id, account_type, account_index, key_class,
        user_identity_id, friend_identity_id, pool_type, address_index
    );
"
    .to_string()
}
