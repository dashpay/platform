//! Return unmined InstantSend records to the mempool once V031 has dropped
//! the locks they rest on.

use key_wallet::transaction_checking::TransactionContext;
use rusqlite::{params, Transaction};

use crate::sqlite::config::LoadPolicy;
use crate::sqlite::error::WalletStorageError;
use crate::sqlite::schema::{blob, core_state};
use crate::sqlite::util::safe_cast::u64_to_i64;

pub(super) fn reopen_instant_send_records(
    tx: &Transaction<'_>,
    policy: LoadPolicy,
) -> Result<(), WalletStorageError> {
    let limit = u64_to_i64("record_blob.limit", blob::BLOB_SIZE_LIMIT_BYTES as u64)?;
    // An oversize blob reads as NULL, so it is never materialized.
    let mut stmt = tx.prepare(
        "SELECT rowid, CASE WHEN length(record_blob) <= ?1 THEN record_blob END \
         FROM core_transactions WHERE height IS NULL AND record_blob IS NOT NULL",
    )?;
    let mut rows = stmt.query([limit])?;
    let mut reopened = Vec::new();
    while let Some(row) = rows.next()? {
        let rowid: i64 = row.get(0)?;
        let record = row
            .get::<_, Vec<u8>>(1)
            .map_err(WalletStorageError::from)
            .and_then(|bytes| core_state::decode_transaction_record(&bytes));
        match record {
            Ok(mut record) if matches!(record.context, TransactionContext::InstantSend(_)) => {
                record.context = TransactionContext::Mempool;
                reopened.push((rowid, blob::encode(&record)?));
            }
            Ok(_) => {}
            Err(error) if policy == LoadPolicy::Strict => return Err(error),
            Err(error) => {
                tracing::warn!(rowid, %error, "V031 skipped an unreadable transaction record");
            }
        }
    }
    for (rowid, record_blob) in reopened {
        tx.execute(
            "UPDATE core_transactions SET record_blob = ?1 WHERE rowid = ?2",
            params![record_blob, rowid],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use dashcore::ephemerealdata::instant_lock::InstantLock;
    use dashcore::hashes::Hash;
    use dashcore::BlockHash;
    use key_wallet::managed_account::transaction_record::TransactionRecord;
    use key_wallet::transaction_checking::BlockInfo;
    use rusqlite::Connection;

    use super::*;
    use crate::sqlite::migrations::{self, insert_test_wallet};

    const WALLET: [u8; 32] = [0x31; 32];

    fn at_v030() -> Connection {
        let mut conn = Connection::open_in_memory().unwrap();
        migrations::runner()
            .set_target(refinery::Target::Version(30))
            .run(&mut conn)
            .unwrap();
        insert_test_wallet(&conn, &WALLET, 0);
        conn
    }

    /// A record told apart by `lock_time`, stored with an InstantSend lock.
    fn store_locked(
        conn: &Connection,
        lock_time: u32,
        context: impl FnOnce(InstantLock) -> TransactionContext,
    ) -> (TransactionRecord, Vec<u8>) {
        let fixture = include_str!("../../../tests/fixtures/v019_kept_records.txt");
        let blob_hex = fixture.split_whitespace().nth(3).unwrap();
        let mut record =
            core_state::decode_transaction_record(&hex::decode(blob_hex).unwrap()).unwrap();
        record.transaction.lock_time = lock_time;
        record.txid = record.transaction.txid();
        let lock = InstantLock {
            txid: record.txid,
            ..Default::default()
        };
        record.context = context(lock.clone());
        let bytes = blob::encode(&record).unwrap();
        let txid = record.txid.to_byte_array();
        conn.execute(
            "INSERT INTO core_transactions (wallet_id, txid, height, finalized, record_blob) \
             VALUES (?1, ?2, ?3, 0, ?4)",
            params![
                &WALLET[..],
                &txid[..],
                record.block_info().map(|block| block.height()),
                bytes
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO core_instant_locks (wallet_id, txid, islock_blob) VALUES (?1, ?2, ?3)",
            params![&WALLET[..], &txid[..], blob::encode(&lock).unwrap()],
        )
        .unwrap();
        (record, bytes)
    }

    fn stored_blob(conn: &Connection, record: &TransactionRecord) -> Vec<u8> {
        conn.query_row(
            "SELECT record_blob FROM core_transactions WHERE txid = ?1",
            [&record.txid.to_byte_array()[..]],
            |row| row.get(0),
        )
        .unwrap()
    }

    fn lock_rows(conn: &Connection) -> i64 {
        conn.query_row("SELECT count(*) FROM core_instant_locks", [], |row| {
            row.get(0)
        })
        .unwrap()
    }

    #[test]
    fn should_drop_stored_locks_and_reopen_only_the_records_resting_on_them() {
        let mut conn = at_v030();
        let (mut locked, _) = store_locked(&conn, 1, TransactionContext::InstantSend);
        let (mempool, mempool_bytes) = store_locked(&conn, 2, |_| TransactionContext::Mempool);
        let (mined, mined_bytes) = store_locked(&conn, 3, |_| {
            TransactionContext::InBlock(BlockInfo::new(90, BlockHash::all_zeros(), 1_700_000_000))
        });

        migrations::run(&mut conn).unwrap();

        assert_eq!(lock_rows(&conn), 0);
        locked.context = TransactionContext::Mempool;
        assert_eq!(stored_blob(&conn, &locked), blob::encode(&locked).unwrap());
        assert_eq!(stored_blob(&conn, &mempool), mempool_bytes);
        assert_eq!(stored_blob(&conn, &mined), mined_bytes);
    }

    #[test]
    fn should_keep_locks_and_records_stored_after_the_upgrade() {
        let mut conn = at_v030();
        migrations::run(&mut conn).unwrap();
        let (locked, bytes) = store_locked(&conn, 1, TransactionContext::InstantSend);

        migrations::run(&mut conn).unwrap();

        assert_eq!(lock_rows(&conn), 1);
        assert_eq!(stored_blob(&conn, &locked), bytes);
    }

    #[test]
    fn should_skip_an_unreadable_record_only_in_recovery() {
        let mut conn = at_v030();
        let (mut locked, _) = store_locked(&conn, 1, TransactionContext::InstantSend);
        let (broken, _) = store_locked(&conn, 2, TransactionContext::InstantSend);
        conn.execute(
            "UPDATE core_transactions SET record_blob = X'FF' WHERE txid = ?1",
            [&broken.txid.to_byte_array()[..]],
        )
        .unwrap();

        migrations::run_for_open(&mut conn, LoadPolicy::Strict).unwrap_err();
        assert_eq!(lock_rows(&conn), 2, "a refused upgrade changes nothing");

        migrations::run_for_open(&mut conn, LoadPolicy::Recovery).unwrap();
        assert_eq!(lock_rows(&conn), 0);
        locked.context = TransactionContext::Mempool;
        assert_eq!(stored_blob(&conn, &locked), blob::encode(&locked).unwrap());
        assert_eq!(stored_blob(&conn, &broken), [0xFF]);
    }
}
