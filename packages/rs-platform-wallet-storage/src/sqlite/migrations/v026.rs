//! Re-apply historical transaction accounting with credit-aware asset-lock direction.

use rusqlite::Transaction;

use super::v022;
use crate::sqlite::config::LoadPolicy;
use crate::sqlite::error::WalletStorageError;

/// Re-run the accounting backfill so databases that applied V022 before
/// credit-aware direction landed end with the same labels as fresh ones.
pub(super) fn backfill_credit_accounting(
    tx: &Transaction<'_>,
    policy: LoadPolicy,
) -> Result<(), WalletStorageError> {
    v022::backfill_accounting_for(tx, policy, "V026")
}

#[cfg(test)]
mod tests {
    use dashcore::transaction::special_transaction::asset_lock::AssetLockPayload;
    use dashcore::transaction::TransactionPayload;
    use dashcore::{Address, BlockHash, ScriptBuf, TxOut};
    use key_wallet::account::{AccountType, StandardAccountType};
    use key_wallet::bip32::ChildIndex;
    use key_wallet::managed_account::transaction_record::{
        InputDetail, OutputDetail, OutputRole, TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext, TransactionType};
    use platform_wallet::test_support::core_fixtures::{foreign_address, outside, pay, spend_of};
    use rusqlite::{params, Connection};

    use crate::sqlite::config::LoadPolicy;
    use crate::sqlite::load_ctx::LoadCtx;
    use crate::sqlite::migrations::{self, insert_test_wallet};
    use crate::sqlite::schema::{blob, core_state};

    fn v025_db(wallet_id: &[u8; 32]) -> Connection {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        migrations::runner()
            .set_target(refinery::Target::Version(25))
            .run(&mut conn)
            .unwrap();
        insert_test_wallet(&conn, wallet_id, 0);
        conn
    }

    fn legacy_foreign_credit_lock(credit_address: &Address) -> TransactionRecord {
        let funding_addr = foreign_address(1);
        let change_addr = foreign_address(2);
        let mut tx = spend_of(
            &[outside(21)],
            vec![
                TxOut {
                    value: 60_000,
                    script_pubkey: ScriptBuf::new_op_return(&[]),
                },
                pay(39_000, &change_addr),
            ],
        );
        tx.version = 3;
        tx.special_transaction_payload = Some(TransactionPayload::AssetLockPayloadType(
            AssetLockPayload::new(vec![pay(60_000, credit_address)]),
        ));
        TransactionRecord::new(
            tx,
            AccountType::Standard {
                index: ChildIndex::ZERO,
                standard_account_type: StandardAccountType::BIP44Account,
            },
            TransactionContext::Mempool,
            TransactionType::AssetLock,
            TransactionDirection::Internal,
            vec![InputDetail {
                index: 0,
                value: 100_000,
                address: funding_addr,
            }],
            vec![
                OutputDetail {
                    index: 0,
                    role: OutputRole::Unspendable,
                    address: None,
                    value: 60_000,
                },
                OutputDetail {
                    index: 1,
                    role: OutputRole::Change,
                    address: Some(change_addr),
                    value: 39_000,
                },
            ],
            -61_000,
        )
    }

    fn unrepresentable_confirmed_record() -> TransactionRecord {
        let owner = foreign_address(3);
        let value = (1 << 62) + 1;
        let tx = spend_of(&[outside(22)], vec![pay(value, &owner), pay(value, &owner)]);
        TransactionRecord::new(
            tx,
            AccountType::Standard {
                index: ChildIndex::ZERO,
                standard_account_type: StandardAccountType::BIP44Account,
            },
            TransactionContext::InBlock(BlockInfo::new(101, BlockHash::all_zeros(), 7)),
            TransactionType::Standard,
            TransactionDirection::Incoming,
            Vec::new(),
            vec![
                OutputDetail {
                    index: 0,
                    role: OutputRole::Received,
                    address: None,
                    value,
                },
                OutputDetail {
                    index: 1,
                    role: OutputRole::Received,
                    address: None,
                    value,
                },
            ],
            0,
        )
    }

    #[test]
    fn should_enforce_strict_and_recovery_policies_on_v026() {
        let wallet_id = [0x86; 32];
        let valid = legacy_foreign_credit_lock(&foreign_address(77));
        let valid_bytes = blob::encode(&valid).unwrap();
        let failing = unrepresentable_confirmed_record();
        let failing_bytes = blob::encode(&failing).unwrap();

        let seed = || {
            let conn = v025_db(&wallet_id);
            // Insert the repairable row first so Strict has a prior write to roll back.
            conn.execute(
                "INSERT INTO core_transactions (wallet_id, txid, finalized, record_blob) \
                 VALUES (?1, ?2, 0, ?3)",
                params![
                    wallet_id.as_slice(),
                    valid.txid.as_byte_array().as_slice(),
                    &valid_bytes,
                ],
            )
            .unwrap();
            // Insert a decodable row whose repair fails after input indexing.
            conn.execute(
                "INSERT INTO core_transactions (wallet_id, txid, height, finalized, record_blob) \
                 VALUES (?1, ?2, 101, 0, ?3)",
                params![
                    wallet_id.as_slice(),
                    failing.txid.as_byte_array().as_slice(),
                    &failing_bytes,
                ],
            )
            .unwrap();
            conn
        };

        // Strict fails and rolls back to V025, restoring the first row's original blob.
        let mut strict_conn = seed();
        migrations::run_for_open(&mut strict_conn, LoadPolicy::Strict)
            .expect_err("Strict must fail V026 when a row fails repair");
        let version: i64 = strict_conn
            .query_row(
                "SELECT MAX(version) FROM refinery_schema_history",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(version, 25);
        let strict_valid_blob: Vec<u8> = strict_conn
            .query_row(
                "SELECT record_blob FROM core_transactions WHERE wallet_id = ?1 AND txid = ?2",
                params![wallet_id.as_slice(), valid.txid.as_byte_array().as_slice()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(strict_valid_blob, valid_bytes);
        let strict_indexed: i64 = strict_conn
            .query_row("SELECT count(*) FROM core_transaction_inputs", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(strict_indexed, 0);

        // Recovery skips the failing row via its per-row savepoint (leaving no
        // input index entry for it), repairs the valid asset lock, and completes at V026.
        let mut recovery_conn = seed();
        migrations::run_for_open(&mut recovery_conn, LoadPolicy::Recovery)
            .expect("Recovery must complete V026 past a row that fails repair");
        let version: i64 = recovery_conn
            .query_row(
                "SELECT MAX(version) FROM refinery_schema_history",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(version, migrations::max_supported_version());
        let repaired =
            core_state::get_tx_record(&recovery_conn, &wallet_id, &valid.txid, &LoadCtx::strict())
                .unwrap()
                .unwrap();
        assert_eq!(repaired.direction, TransactionDirection::Outgoing);
        let valid_indexed: i64 = recovery_conn
            .query_row(
                "SELECT count(*) FROM core_transaction_inputs WHERE wallet_id = ?1 AND txid = ?2",
                params![wallet_id.as_slice(), valid.txid.as_byte_array().as_slice()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(valid_indexed, valid.transaction.input.len() as i64);
        let failing_indexed: i64 = recovery_conn
            .query_row(
                "SELECT count(*) FROM core_transaction_inputs WHERE wallet_id = ?1 AND txid = ?2",
                params![
                    wallet_id.as_slice(),
                    failing.txid.as_byte_array().as_slice()
                ],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(failing_indexed, 0);
        let untouched: Vec<u8> = recovery_conn
            .query_row(
                "SELECT record_blob FROM core_transactions WHERE wallet_id = ?1 AND txid = ?2",
                params![
                    wallet_id.as_slice(),
                    failing.txid.as_byte_array().as_slice()
                ],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(untouched, failing_bytes);
    }

    #[test]
    #[tracing_test::traced_test]
    fn should_log_v026_migration_context_when_recovery_skips_a_row() {
        let wallet_id = [0x87; 32];
        let failing = unrepresentable_confirmed_record();
        let failing_bytes = blob::encode(&failing).unwrap();
        let mut conn = v025_db(&wallet_id);
        conn.execute(
            "INSERT INTO core_transactions (wallet_id, txid, height, finalized, record_blob) \
             VALUES (?1, ?2, 101, 0, ?3)",
            params![
                wallet_id.as_slice(),
                failing.txid.as_byte_array().as_slice(),
                &failing_bytes,
            ],
        )
        .unwrap();

        migrations::run_for_open(&mut conn, LoadPolicy::Recovery)
            .expect("Recovery must complete V026 past a row that fails repair");

        assert!(
            logs_contain("V026 skipped an unreadable historical transaction"),
            "V026 Recovery skip warning must identify V026"
        );
        assert!(
            !logs_contain("V022 skipped an unreadable historical transaction"),
            "V026 Recovery skip warning must not hardcode V022"
        );
    }
}
