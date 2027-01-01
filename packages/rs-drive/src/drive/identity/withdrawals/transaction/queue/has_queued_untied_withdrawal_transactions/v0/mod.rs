use crate::drive::identity::withdrawals::paths::get_withdrawal_transactions_queue_path_vec;
use crate::drive::Drive;
use crate::error::Error;
use grovedb::query_result_type::QueryResultType;
use grovedb::{PathQuery, Query, SizedQuery, TransactionArg};
use platform_version::version::PlatformVersion;

impl Drive {
    #[inline(always)]
    pub(super) fn has_queued_untied_withdrawal_transactions_v0(
        &self,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        let mut query = Query::new();
        query.insert_all();
        let path_query = PathQuery::new(
            get_withdrawal_transactions_queue_path_vec(),
            SizedQuery::new(query, Some(1), None),
        );

        let (queued_transactions, _) = self.grove_get_raw_path_query(
            &path_query,
            transaction,
            QueryResultType::QueryKeyElementPairResultType,
            &mut vec![],
            &platform_version.drive,
        )?;

        Ok(!queued_transactions.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use crate::drive::Drive;
    use crate::util::batch::drive_op_batch::WithdrawalOperationType;
    use crate::util::batch::DriveOperation;
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::block::block_info::BlockInfo;
    use dpp::version::PLATFORM_VERSIONS;
    use grovedb::Transaction;
    use platform_version::version::PlatformVersion;

    fn apply(
        drive: &Drive,
        operations: Vec<DriveOperation>,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) {
        drive
            .apply_drive_operations(
                operations,
                true,
                &BlockInfo::default(),
                Some(transaction),
                platform_version,
            )
            .expect("expected to apply the operations");
    }

    /// One queued transaction is enough, and one that was dequeued for signing no longer counts
    #[test]
    fn should_tell_whether_a_withdrawal_transaction_is_queued() {
        let platform_version = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        let transaction = drive.grove.start_transaction();
        let is_any_queued = || {
            drive
                .has_queued_untied_withdrawal_transactions(Some(&transaction), platform_version)
                .expect("expected to read the queue")
        };
        assert!(!is_any_queued());

        let mut operations = vec![];
        drive
            .add_enqueue_untied_withdrawal_transaction_operations(
                vec![(1, vec![1; 32]), (2, vec![2; 32])],
                100,
                &mut operations,
                platform_version,
            )
            .expect("expected to enqueue");
        apply(&drive, operations, &transaction, platform_version);
        assert!(is_any_queued());
        assert!(
            !drive
                .has_queued_untied_withdrawal_transactions(None, platform_version)
                .expect("expected to read the queue"),
            "the committed state has an empty queue"
        );

        for left_queued in [true, false] {
            let mut operations = vec![];
            drive
                .dequeue_untied_withdrawal_transactions(
                    1,
                    Some(&transaction),
                    &mut operations,
                    platform_version,
                )
                .expect("expected to dequeue");
            apply(&drive, operations, &transaction, platform_version);
            assert_eq!(is_any_queued(), left_queued);
        }
    }

    /// Every protocol version asks at the end of each block. The transaction is written to the
    /// queue alone: the trees that pooling and dequeuing also write exist from protocol version 4.
    #[test]
    fn should_read_the_queue_at_every_protocol_version() {
        for platform_version in PLATFORM_VERSIONS {
            let drive = setup_drive_with_initial_state_structure(Some(platform_version));
            let transaction = drive.grove.start_transaction();
            let is_any_queued = || {
                drive
                    .has_queued_untied_withdrawal_transactions(Some(&transaction), platform_version)
                    .expect("expected to read the queue")
            };
            let protocol_version = platform_version.protocol_version;
            assert!(!is_any_queued(), "protocol version {protocol_version}");

            apply(
                &drive,
                vec![DriveOperation::WithdrawalOperation(
                    WithdrawalOperationType::InsertTransactions {
                        withdrawal_transactions: vec![(1, vec![1; 32])],
                    },
                )],
                &transaction,
                platform_version,
            );
            assert!(is_any_queued(), "protocol version {protocol_version}");
        }
    }
}
