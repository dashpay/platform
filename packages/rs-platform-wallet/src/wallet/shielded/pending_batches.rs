//! The SQLite rows of the batches a wallet signed and has not resolved yet.
//!
//! A batch is kept as the exact bytes of every attempt and the nonces it reserved, each
//! attempt before it is sent: the first one once it is signed, and a legacy-form fallback
//! between its signature and its send. A resolved batch has no rows: nothing about it is left
//! to wait for.
//!
//! After a restart the SDK reads the unresolved rows back and pins their nonces before it
//! hands out an identity-contract nonce, and the wallet resolves them by a proved inclusion
//! of either attempt or a proved consumed first nonce.

use dpp::prelude::Identifier;
use dpp::state_transition::split_form::StateTransitionInForm;
use rusqlite::{params, Connection};

use super::token_pool::{from_sql_u64, to_sql_u64};
use crate::error::PlatformWalletError;
use crate::wallet::identity::network::{
    PendingBatch, PendingBatchAttempt, PendingBatchState, ReservedNonces,
};
use crate::wallet::platform_wallet::WalletId;

fn storage(context: &str) -> impl Fn(rusqlite::Error) -> PlatformWalletError + '_ {
    move |e| PlatformWalletError::ShieldedStoreError(format!("pending batch {context}: {e}"))
}

fn bytes32(bytes: Vec<u8>, what: &str) -> Result<[u8; 32], PlatformWalletError> {
    <[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| {
        PlatformWalletError::ShieldedStoreError(format!(
            "pending batch {what} is {} bytes, not 32",
            bytes.len()
        ))
    })
}

pub(super) fn create_tables(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS shielded_pending_batches (
            intent_id    BLOB    NOT NULL PRIMARY KEY,
            wallet_id    BLOB    NOT NULL,
            identity_id  BLOB    NOT NULL,
            first_contract BLOB  NOT NULL,
            sequence     INTEGER NOT NULL,
            protocol_version INTEGER,
            refused_on_arrival INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS shielded_pending_batch_attempts (
            intent_id    BLOB    NOT NULL,
            position     INTEGER NOT NULL,
            attempt_id   BLOB    NOT NULL,
            transaction_bytes BLOB NOT NULL,
            witness      BLOB,
            PRIMARY KEY (intent_id, position)
        );
        CREATE TABLE IF NOT EXISTS shielded_pending_batch_nonces (
            intent_id    BLOB    NOT NULL,
            position     INTEGER NOT NULL,
            contract_id  BLOB    NOT NULL,
            first_nonce  INTEGER NOT NULL,
            last_nonce   INTEGER NOT NULL,
            PRIMARY KEY (intent_id, position)
        );
        CREATE TABLE IF NOT EXISTS shielded_pending_batch_spent_notes (
            intent_id    BLOB    NOT NULL,
            nullifier    BLOB    NOT NULL,
            PRIMARY KEY (intent_id, nullifier)
        );",
    )?;
    // Existing rows have no reliable construction version. Leave them NULL
    // so replay can discover the appropriate codec from verified metadata.
    let columns = conn
        .prepare("PRAGMA table_info(shielded_pending_batches)")?
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if !columns.iter().any(|column| column == "protocol_version") {
        conn.execute(
            "ALTER TABLE shielded_pending_batches ADD COLUMN protocol_version INTEGER",
            [],
        )?;
    }
    // A batch kept before this was recorded says nothing of its sends: a node may hold it.
    if !columns.iter().any(|column| column == "refused_on_arrival") {
        conn.execute(
            "ALTER TABLE shielded_pending_batches \
             ADD COLUMN refused_on_arrival INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    Ok(())
}

const CHILD_TABLES: [&str; 3] = [
    "shielded_pending_batch_attempts",
    "shielded_pending_batch_nonces",
    "shielded_pending_batch_spent_notes",
];

fn delete_intent(conn: &Connection, intent_id: &[u8; 32]) -> Result<(), PlatformWalletError> {
    for table in CHILD_TABLES {
        conn.execute(
            &format!("DELETE FROM {table} WHERE intent_id = ?1"),
            params![intent_id.as_slice()],
        )
        .map_err(storage("delete"))?;
    }
    conn.execute(
        "DELETE FROM shielded_pending_batches WHERE intent_id = ?1",
        params![intent_id.as_slice()],
    )
    .map_err(storage("delete"))?;
    Ok(())
}

/// Keep `batch` as it now stands, in one transaction: an unresolved batch replaces the rows
/// of its intent, keeping its place in the order, and a resolved one removes them.
pub(super) fn store(
    conn: &mut Connection,
    batch: &PendingBatch,
) -> Result<(), PlatformWalletError> {
    store_signed(conn, batch, &[])
}

/// Set whether every send of the kept batch `intent_id` was refused on arrival. Returns whether
/// the batch is still kept: one settled and removed meanwhile is not inserted again.
pub(super) fn set_refused_on_arrival(
    conn: &Connection,
    intent_id: &[u8; 32],
    refused_on_arrival: bool,
) -> Result<bool, PlatformWalletError> {
    let changed = conn
        .execute(
            "UPDATE shielded_pending_batches SET refused_on_arrival = ?2 WHERE intent_id = ?1",
            params![intent_id.as_slice(), refused_on_arrival],
        )
        .map_err(storage("write"))?;
    Ok(changed > 0)
}

/// Keep `batch` as [`store`] does and, in the same transaction, the pool deposits the signed
/// attempts `transitions` carry: either both are kept or neither is.
pub(super) fn store_signed(
    conn: &mut Connection,
    batch: &PendingBatch,
    transitions: &[&StateTransitionInForm],
) -> Result<(), PlatformWalletError> {
    let tx = conn.transaction().map_err(storage("begin"))?;
    write(&tx, batch)?;
    for signed in transitions {
        super::token_pool_identity::record_batch_deposits(
            &tx,
            batch.wallet_id,
            batch.identity_id,
            signed.transition(),
        )?;
    }
    tx.commit().map_err(storage("commit"))
}

fn write(tx: &Connection, batch: &PendingBatch) -> Result<(), PlatformWalletError> {
    let sequence: Option<i64> = tx
        .query_row(
            "SELECT sequence FROM shielded_pending_batches WHERE intent_id = ?1",
            params![batch.intent_id.as_slice()],
            |row| row.get(0),
        )
        .map(Some)
        .or_else(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            e => Err(e),
        })
        .map_err(storage("read"))?;
    delete_intent(tx, &batch.intent_id)?;
    if batch.state == PendingBatchState::Unresolved {
        let sequence = match sequence {
            Some(sequence) => sequence,
            None => tx
                .query_row(
                    "SELECT COALESCE(MAX(sequence), -1) + 1 FROM shielded_pending_batches",
                    [],
                    |row| row.get(0),
                )
                .map_err(storage("order"))?,
        };
        tx.execute(
            "INSERT INTO shielded_pending_batches \
             (intent_id, wallet_id, identity_id, first_contract, sequence, protocol_version, \
              refused_on_arrival) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                batch.intent_id.as_slice(),
                batch.wallet_id.as_slice(),
                batch.identity_id.as_slice(),
                batch.first_contract.as_slice(),
                sequence,
                batch.protocol_version,
                batch.refused_on_arrival
            ],
        )
        .map_err(storage("write"))?;
        for (position, attempt) in batch.attempts.iter().enumerate() {
            tx.execute(
                "INSERT INTO shielded_pending_batch_attempts \
                 (intent_id, position, attempt_id, transaction_bytes, witness) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    batch.intent_id.as_slice(),
                    position as i64,
                    attempt.id.as_slice(),
                    attempt.transaction.as_slice(),
                    attempt.witness.as_deref()
                ],
            )
            .map_err(storage("write attempt"))?;
        }
        for (position, range) in batch.nonces.iter().enumerate() {
            tx.execute(
                "INSERT INTO shielded_pending_batch_nonces \
                 (intent_id, position, contract_id, first_nonce, last_nonce) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    batch.intent_id.as_slice(),
                    position as i64,
                    range.contract_id.as_slice(),
                    to_sql_u64(range.first, "batch nonce")?,
                    to_sql_u64(range.last, "batch nonce")?
                ],
            )
            .map_err(storage("write nonces"))?;
        }
        for nullifier in &batch.notes_spent_elsewhere {
            tx.execute(
                "INSERT INTO shielded_pending_batch_spent_notes (intent_id, nullifier) \
                 VALUES (?1, ?2)",
                params![batch.intent_id.as_slice(), nullifier.as_slice()],
            )
            .map_err(storage("write spent note"))?;
        }
    }
    Ok(())
}

/// The unresolved batches `identity_id` of `wallet_id` signed, oldest first.
pub(super) fn load(
    conn: &Connection,
    wallet_id: WalletId,
    identity_id: Identifier,
) -> Result<Vec<PendingBatch>, PlatformWalletError> {
    read(
        conn,
        "WHERE wallet_id = ?1 AND identity_id = ?2",
        params![wallet_id.as_slice(), identity_id.as_slice()],
    )
}

/// Every unresolved batch kept, of every wallet and identity, oldest first.
pub(super) fn load_all(conn: &Connection) -> Result<Vec<PendingBatch>, PlatformWalletError> {
    read(conn, "", params![])
}

/// The batches the `filter` clause selects, oldest first.
fn read(
    conn: &Connection,
    filter: &str,
    filter_params: &[&dyn rusqlite::ToSql],
) -> Result<Vec<PendingBatch>, PlatformWalletError> {
    let mut statement = conn
        .prepare(&format!(
            "SELECT intent_id, wallet_id, identity_id, first_contract, protocol_version, \
             refused_on_arrival \
             FROM shielded_pending_batches {filter} ORDER BY sequence"
        ))
        .map_err(storage("read"))?;
    let intents = statement
        .query_map(filter_params, |row| {
            Ok((
                row.get::<_, Vec<u8>>(0)?,
                row.get::<_, Vec<u8>>(1)?,
                row.get::<_, Vec<u8>>(2)?,
                row.get::<_, Vec<u8>>(3)?,
                row.get::<_, Option<u32>>(4)?,
                row.get::<_, bool>(5)?,
            ))
        })
        .map_err(storage("read"))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage("read"))?;
    let mut batches = Vec::with_capacity(intents.len());
    for (intent_id, wallet_id, identity_id, first_contract, protocol_version, refused_on_arrival) in
        intents
    {
        let intent_id = bytes32(intent_id, "intent id")?;
        let wallet_id: WalletId = bytes32(wallet_id, "wallet id")?;
        let identity_id = Identifier::new(bytes32(identity_id, "identity id")?);
        let first_contract = Identifier::new(bytes32(first_contract, "first contract")?);
        let attempts = conn
            .prepare(
                "SELECT attempt_id, transaction_bytes, witness \
                 FROM shielded_pending_batch_attempts WHERE intent_id = ?1 ORDER BY position",
            )
            .map_err(storage("read attempts"))?
            .query_map(params![intent_id.as_slice()], |row| {
                Ok((
                    row.get::<_, Vec<u8>>(0)?,
                    row.get::<_, Vec<u8>>(1)?,
                    row.get::<_, Option<Vec<u8>>>(2)?,
                ))
            })
            .map_err(storage("read attempts"))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(storage("read attempts"))?
            .into_iter()
            .map(|(id, transaction, witness)| {
                Ok(PendingBatchAttempt {
                    id: bytes32(id, "attempt id")?,
                    transaction,
                    witness,
                })
            })
            .collect::<Result<Vec<_>, PlatformWalletError>>()?;
        let nonces = conn
            .prepare(
                "SELECT contract_id, first_nonce, last_nonce \
                 FROM shielded_pending_batch_nonces WHERE intent_id = ?1 ORDER BY position",
            )
            .map_err(storage("read nonces"))?
            .query_map(params![intent_id.as_slice()], |row| {
                Ok((
                    row.get::<_, Vec<u8>>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })
            .map_err(storage("read nonces"))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(storage("read nonces"))?
            .into_iter()
            .map(|(contract_id, first, last)| {
                Ok(ReservedNonces {
                    contract_id: Identifier::new(bytes32(contract_id, "contract id")?),
                    first: from_sql_u64(first, "batch nonce")?,
                    last: from_sql_u64(last, "batch nonce")?,
                })
            })
            .collect::<Result<Vec<_>, PlatformWalletError>>()?;
        let notes_spent_elsewhere = conn
            .prepare(
                "SELECT nullifier FROM shielded_pending_batch_spent_notes \
                 WHERE intent_id = ?1 ORDER BY rowid",
            )
            .map_err(storage("read spent notes"))?
            .query_map(params![intent_id.as_slice()], |row| {
                row.get::<_, Vec<u8>>(0)
            })
            .map_err(storage("read spent notes"))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(storage("read spent notes"))?
            .into_iter()
            .map(|nullifier| bytes32(nullifier, "spent note"))
            .collect::<Result<Vec<_>, _>>()?;
        batches.push(PendingBatch {
            intent_id,
            protocol_version,
            wallet_id,
            identity_id,
            attempts,
            first_contract,
            nonces,
            notes_spent_elsewhere,
            refused_on_arrival,
            state: PendingBatchState::Unresolved,
        });
    }
    Ok(batches)
}

/// Remove every pending batch of `wallet_id`, with the wallet.
pub(super) fn purge_wallet(
    conn: &Connection,
    wallet_id: WalletId,
) -> Result<(), PlatformWalletError> {
    let mut statement = conn
        .prepare("SELECT intent_id FROM shielded_pending_batches WHERE wallet_id = ?1")
        .map_err(storage("purge"))?;
    let intent_ids = statement
        .query_map(params![wallet_id.as_slice()], |row| {
            row.get::<_, Vec<u8>>(0)
        })
        .map_err(storage("purge"))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage("purge"))?;
    for intent_id in intent_ids {
        delete_intent(conn, &bytes32(intent_id, "intent id")?)?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "pending_batches_tests.rs"]
mod tests;
