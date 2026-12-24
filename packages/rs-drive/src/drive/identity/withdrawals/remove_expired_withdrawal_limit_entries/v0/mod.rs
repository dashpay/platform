use crate::drive::identity::withdrawals::paths::{
    get_withdrawal_core_credit_pool_balances_path_vec,
    get_withdrawal_credit_inflows_sum_tree_path_vec, get_withdrawal_transactions_sum_tree_path_vec,
};
use crate::drive::Drive;
use crate::error::Error;
use crate::util::grove_operations::BatchDeleteApplyType;
use dpp::prelude::{CoreBlockHeight, TimestampMillis};
use grovedb::{MaybeTree, PathQuery, QueryItem, TransactionArg};
use platform_version::version::PlatformVersion;

impl Drive {
    #[inline(always)]
    pub(super) fn remove_expired_withdrawal_limit_entries_v0(
        &self,
        block_time_ms: TimestampMillis,
        oldest_read_core_height: Option<CoreBlockHeight>,
        limit: u16,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        // Each tree with the key its expired entries sort below
        let expired_below = [
            Some((
                get_withdrawal_transactions_sum_tree_path_vec(),
                block_time_ms.to_be_bytes().to_vec(),
            )),
            Some((
                get_withdrawal_credit_inflows_sum_tree_path_vec(),
                block_time_ms.to_be_bytes().to_vec(),
            )),
            oldest_read_core_height.map(|core_height| {
                (
                    get_withdrawal_core_credit_pool_balances_path_vec(),
                    core_height.to_be_bytes().to_vec(),
                )
            }),
        ];

        let mut batch_operations = vec![];

        for (path, before_key) in expired_below.into_iter().flatten() {
            let mut path_query =
                PathQuery::new_single_query_item(path, QueryItem::RangeTo(..before_key));

            path_query.query.limit = Some(limit);

            self.batch_delete_items_in_path_query(
                &path_query,
                true,
                // we know that we are not deleting a subtree
                BatchDeleteApplyType::StatefulBatchDelete {
                    is_known_to_be_subtree_with_sum: Some(MaybeTree::NotTree),
                },
                transaction,
                &mut batch_operations,
                &platform_version.drive,
            )?;
        }

        self.apply_batch_low_level_drive_operations(
            None,
            transaction,
            batch_operations,
            &mut vec![],
            &platform_version.drive,
        )
    }
}

#[cfg(test)]
mod tests {
    use crate::drive::identity::withdrawals::paths::{
        get_withdrawal_core_credit_pool_balances_path_vec,
        get_withdrawal_credit_inflows_sum_tree_path_vec,
        get_withdrawal_transactions_sum_tree_path_vec,
    };
    use crate::drive::Drive;
    use crate::util::grove_operations::BatchInsertApplyType;
    use crate::util::object_size_info::PathKeyElementInfo;
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use grovedb::query_result_type::QueryResultType;
    use grovedb::{Element, PathQuery, Query, Transaction};
    use platform_version::version::PlatformVersion;

    /// Every protocol version that selects the method
    fn versions() -> impl Iterator<Item = &'static PlatformVersion> {
        (14..=PlatformVersion::latest().protocol_version)
            .map(|version| PlatformVersion::get(version).expect("expected a protocol version"))
    }

    /// Writes one entry at each time to the reservations and to the credit inflows, and one
    /// balance at each Core height
    fn record(
        drive: &Drive,
        times: &[u64],
        core_heights: &[u32],
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) {
        let mut operations = vec![];
        for path in [
            get_withdrawal_transactions_sum_tree_path_vec(),
            get_withdrawal_credit_inflows_sum_tree_path_vec(),
        ] {
            for time_ms in times {
                drive
                    .batch_insert_sum_item_or_add_to_if_already_exists(
                        PathKeyElementInfo::PathKeyElement::<0>((
                            path.clone(),
                            time_ms.to_be_bytes().to_vec(),
                            Element::new_sum_item(100),
                        )),
                        BatchInsertApplyType::StatefulBatchInsert,
                        Some(transaction),
                        &mut operations,
                        &platform_version.drive,
                    )
                    .expect("expected to insert the entry");
            }
        }
        drive
            .apply_batch_low_level_drive_operations(
                None,
                Some(transaction),
                operations,
                &mut vec![],
                &platform_version.drive,
            )
            .expect("expected to apply the entries");
        let balances: Vec<_> = core_heights.iter().map(|height| (*height, 1)).collect();
        drive
            .record_core_credit_pool_blocks(&balances, Some(transaction), platform_version)
            .expect("expected to record the balances");
    }

    fn keys(
        drive: &Drive,
        path: Vec<Vec<u8>>,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Vec<Vec<u8>> {
        let mut query = Query::new();
        query.insert_all();
        drive
            .grove_get_raw_path_query(
                &PathQuery::new_unsized(path, query),
                Some(transaction),
                QueryResultType::QueryKeyElementPairResultType,
                &mut vec![],
                &platform_version.drive,
            )
            .expect("expected to read the tree")
            .0
            .to_keys()
    }

    /// The reservations and the credit inflows are left with one entry at each time, and the
    /// balances with one at each Core height
    fn assert_left(
        drive: &Drive,
        times: &[u64],
        core_heights: &[u32],
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) {
        for path in [
            get_withdrawal_transactions_sum_tree_path_vec(),
            get_withdrawal_credit_inflows_sum_tree_path_vec(),
        ] {
            assert_eq!(
                keys(drive, path, transaction, platform_version),
                times
                    .iter()
                    .map(|time_ms| time_ms.to_be_bytes().to_vec())
                    .collect::<Vec<_>>()
            );
        }
        assert_eq!(
            keys(
                drive,
                get_withdrawal_core_credit_pool_balances_path_vec(),
                transaction,
                platform_version
            ),
            core_heights
                .iter()
                .map(|height| height.to_be_bytes().to_vec())
                .collect::<Vec<_>>()
        );
    }

    /// The oldest entries go first, up to the limit in each tree, and an entry at the bound stays
    #[test]
    fn should_remove_the_oldest_expired_entries_of_each_tree_up_to_the_limit() {
        for platform_version in versions() {
            let drive = setup_drive_with_initial_state_structure(Some(platform_version));
            let transaction = drive.grove.start_transaction();
            record(
                &drive,
                &[10, 20, 30, 40],
                &[1, 2, 3, 4],
                &transaction,
                platform_version,
            );

            for (times_left, core_heights_left) in [
                (&[30, 40][..], &[3, 4][..]),
                (&[40][..], &[4][..]),
                (&[40][..], &[4][..]),
            ] {
                drive
                    .remove_expired_withdrawal_limit_entries(
                        40,
                        Some(4),
                        2,
                        Some(&transaction),
                        platform_version,
                    )
                    .expect("expected to remove the expired entries");
                assert_left(
                    &drive,
                    times_left,
                    core_heights_left,
                    &transaction,
                    platform_version,
                );
            }
        }
    }

    #[test]
    fn should_remove_no_balance_without_a_core_height() {
        for platform_version in versions() {
            let drive = setup_drive_with_initial_state_structure(Some(platform_version));
            let transaction = drive.grove.start_transaction();
            record(&drive, &[10, 20], &[1, 2], &transaction, platform_version);

            drive
                .remove_expired_withdrawal_limit_entries(
                    20,
                    None,
                    64,
                    Some(&transaction),
                    platform_version,
                )
                .expect("expected to remove the expired entries");

            assert_left(&drive, &[20], &[1, 2], &transaction, platform_version);
        }
    }

    #[test]
    fn should_remove_nothing_from_empty_trees() {
        for platform_version in versions() {
            let drive = setup_drive_with_initial_state_structure(Some(platform_version));
            let transaction = drive.grove.start_transaction();

            drive
                .remove_expired_withdrawal_limit_entries(
                    20,
                    Some(2),
                    64,
                    Some(&transaction),
                    platform_version,
                )
                .expect("expected to remove nothing");

            assert_left(&drive, &[], &[], &transaction, platform_version);
        }
    }
}
