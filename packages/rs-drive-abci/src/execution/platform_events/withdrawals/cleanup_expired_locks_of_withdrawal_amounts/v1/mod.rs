use crate::error::Error;
use crate::platform_types::platform::Platform;

use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;

use dpp::version::PlatformVersion;
use dpp::withdrawal::core_credit_pool_unlock_limit::core_credit_pool_window_blocks;
use drive::grovedb::Transaction;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Version 1 differs from version 0 in also pruning the trees of the withdrawal limit that
    /// exist from protocol version 14, each with the same per-block limit:
    ///
    /// * the expired entries of the credit inflows sum tree, keyed like the reservations by
    ///   the block time they stop counting toward the daily withdrawal limit;
    /// * the recorded Core credit pool balances older than the farthest window start the
    ///   Core-anchored limit reads (Core's credit pool window back).
    pub(super) fn cleanup_expired_locks_of_withdrawal_amounts_v1(
        &self,
        block_info: &BlockInfo,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let limit = platform_version
            .drive_abci
            .withdrawal_constants
            .cleanup_expired_locks_of_withdrawal_amounts_limit;

        if limit == 0 {
            // No clean up
            return Ok(());
        }

        // The Core-anchored limit never reads a balance older than its farthest window start.
        let oldest_read_core_height =
            block_info
                .core_height
                .checked_sub(core_credit_pool_window_blocks(
                    self.config.network,
                    platform_version,
                )?);

        // Moved into Drive unchanged, so protocol versions 14 and 15, which select this generation
        // too, delete the same entries as they did, in the same order and in one batch
        self.drive
            .remove_expired_withdrawal_limit_entries(
                block_info.time_ms,
                oldest_read_core_height,
                limit,
                Some(transaction),
                platform_version,
            )
            .map_err(Error::Drive)
    }
}

#[cfg(test)]
mod tests {
    use crate::test::helpers::setup::TestPlatformBuilder;
    use dpp::block::block_info::BlockInfo;
    use dpp::block::epoch::Epoch;
    use dpp::version::PlatformVersion;
    use drive::drive::identity::withdrawals::paths::{
        get_withdrawal_credit_inflows_sum_tree_path_vec,
        get_withdrawal_transactions_sum_tree_path_vec,
    };
    use drive::grovedb::{Element, PathQuery, Query, SizedQuery};
    use drive::util::grove_operations::BatchInsertApplyType;
    use drive::util::object_size_info::PathKeyElementInfo;

    /// Both the reserved withdrawal amounts and the credit inflows expire on the same
    /// schedule; the v1 cleanup must prune the entries of both trees whose key is before the
    /// block time and leave the rest.
    #[test]
    fn should_prune_expired_entries_of_both_sum_trees() {
        let platform_version = PlatformVersion::latest();
        let platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_initial_state_structure();

        let transaction = platform.drive.grove.start_transaction();

        let now_ms: u64 = 1_000_000;

        for path in [
            get_withdrawal_transactions_sum_tree_path_vec(),
            get_withdrawal_credit_inflows_sum_tree_path_vec(),
        ] {
            for (key_time_ms, amount) in [(now_ms - 1, 100i64), (now_ms, 250i64)] {
                let mut drive_operations = vec![];
                platform
                    .drive
                    .batch_insert_sum_item_or_add_to_if_already_exists(
                        PathKeyElementInfo::PathKeyElement::<0>((
                            path.clone(),
                            key_time_ms.to_be_bytes().to_vec(),
                            Element::new_sum_item(amount),
                        )),
                        BatchInsertApplyType::StatefulBatchInsert,
                        Some(&transaction),
                        &mut drive_operations,
                        &platform_version.drive,
                    )
                    .expect("expected to insert the entry");
                platform
                    .drive
                    .apply_batch_low_level_drive_operations(
                        None,
                        Some(&transaction),
                        drive_operations,
                        &mut vec![],
                        &platform_version.drive,
                    )
                    .expect("expected to apply the entry");
            }
        }

        platform
            .cleanup_expired_locks_of_withdrawal_amounts_v1(
                &BlockInfo {
                    time_ms: now_ms,
                    height: 100,
                    core_height: 10,
                    epoch: Epoch::default(),
                },
                &transaction,
                platform_version,
            )
            .expect("expected the cleanup to succeed");

        for path in [
            get_withdrawal_transactions_sum_tree_path_vec(),
            get_withdrawal_credit_inflows_sum_tree_path_vec(),
        ] {
            let mut query = Query::new();
            query.insert_all();
            let (results, _) = platform
                .drive
                .grove_get_raw_path_query(
                    &PathQuery::new(path, SizedQuery::new(query, None, None)),
                    Some(&transaction),
                    drive::grovedb::query_result_type::QueryResultType::QueryKeyElementPairResultType,
                    &mut vec![],
                    &platform_version.drive,
                )
                .expect("expected to query the tree");
            let keys: Vec<_> = results
                .to_key_elements()
                .into_iter()
                .map(|(key, _)| key)
                .collect();
            // The entry exactly at the block time is not expired yet (strict `<`).
            assert_eq!(keys, vec![now_ms.to_be_bytes().to_vec()]);
        }
    }

    /// Recorded Core credit pool balances older than the farthest window start the
    /// Core-anchored limit reads are pruned by Core height.
    #[test]
    fn should_prune_core_credit_pool_balances_older_than_the_window() {
        let platform_version = PlatformVersion::latest();
        let platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_initial_state_structure();
        let transaction = platform.drive.grove.start_transaction();

        platform
            .drive
            .record_core_credit_pool_blocks(
                &[(423, 1), (424, 1), (425, 1)],
                Some(&transaction),
                platform_version,
            )
            .expect("expected to record the blocks");

        platform
            .cleanup_expired_locks_of_withdrawal_amounts_v1(
                &BlockInfo {
                    time_ms: 1_000_000,
                    height: 100,
                    core_height: 1000,
                    epoch: Epoch::default(),
                },
                &transaction,
                platform_version,
            )
            .expect("expected the cleanup to succeed");

        // Core's mainnet window at 1000 starts at 424: 423 goes.
        assert_eq!(
            platform
                .drive
                .fetch_core_credit_pool_balances(0..=1000, Some(&transaction), platform_version)
                .expect("expected the balances")
                .into_keys()
                .collect::<Vec<_>>(),
            vec![424, 425]
        );
    }
}
