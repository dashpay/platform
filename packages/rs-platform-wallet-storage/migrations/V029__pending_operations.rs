//! Add the pending operation store: the operations a wallet sent, or is
//! about to send, and does not know the outcome of.
//!
//! Three tables, written only by `sqlite::outbox::SqliteOutboxStore`, the
//! `platform_wallet::outbox::store::OutboxStore` of this database:
//!
//! - `outbox_operations`: one row per operation. `kind` / `payload` and
//!   `state` / `state_height` / `state_detail` are the stored forms
//!   `platform-wallet` defines (`OperationKind::tag` / `payload`,
//!   `OperationState::encode`). The wallet and the intent key are columns of
//!   their own, so a row whose kind or state a build does not know still
//!   names them. `open` is 1 until the operation's outcome is in the
//!   wallet's state.
//! - `outbox_attempts`: the signed transitions of an operation, byte for
//!   byte as they are broadcast, with the hash the network knows them by.
//! - `outbox_gates`: the resources an open operation holds. The primary key
//!   is what refuses a second spend from one.
//!
//! The partial unique index on `(wallet_id, intent_key) WHERE open = 1`
//! is what refuses a second open operation with the same intent.
//!
//! An operation's attempts and gates are deleted with its row, by foreign
//! key.
//!
//! `wallet_id` carries no foreign key to `wallets`: an operation is recorded
//! the moment before it is signed, and under `FlushMode::Manual` its wallet's
//! row can still be in the buffer then. A trigger removes a deleted wallet's
//! operations instead.
//!
//! Purely additive: an upgraded database starts with no pending operation.

pub fn migration() -> String {
    "\
CREATE TABLE outbox_operations (
    op_id BLOB NOT NULL PRIMARY KEY,
    wallet_id BLOB NOT NULL,
    kind INTEGER NOT NULL,
    payload BLOB NOT NULL,
    intent_key TEXT NOT NULL,
    state INTEGER NOT NULL,
    state_height INTEGER,
    state_detail INTEGER,
    applied INTEGER NOT NULL,
    open INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    last_attempt_at INTEGER,
    rebroadcasts INTEGER NOT NULL,
    closed_at INTEGER
) WITHOUT ROWID;
CREATE UNIQUE INDEX outbox_open_intent
    ON outbox_operations (wallet_id, intent_key) WHERE open = 1;
CREATE INDEX outbox_operations_wallet ON outbox_operations (wallet_id);
CREATE TABLE outbox_attempts (
    op_id BLOB NOT NULL,
    seq INTEGER NOT NULL,
    bytes BLOB NOT NULL,
    st_hash BLOB NOT NULL,
    protocol_version INTEGER NOT NULL,
    dispatch INTEGER NOT NULL,
    PRIMARY KEY (op_id, seq),
    FOREIGN KEY (op_id) REFERENCES outbox_operations(op_id) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE TABLE outbox_gates (
    wallet_id BLOB NOT NULL,
    gate_kind INTEGER NOT NULL,
    resource BLOB NOT NULL,
    op_id BLOB NOT NULL,
    PRIMARY KEY (wallet_id, gate_kind, resource),
    FOREIGN KEY (op_id) REFERENCES outbox_operations(op_id) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE INDEX outbox_gates_operation ON outbox_gates (op_id);
CREATE TRIGGER cascade_outbox_on_wallet_delete
AFTER DELETE ON wallets
FOR EACH ROW
BEGIN
    DELETE FROM outbox_operations WHERE wallet_id = OLD.wallet_id;
END;
"
    .to_string()
}
