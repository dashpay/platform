use dpp::block::block_info::BlockInfo;
use metrics::gauge;

use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;

use crate::metrics::{
    GAUGE_CREDIT_WITHDRAWAL_LIMIT_AVAILABLE, GAUGE_CREDIT_WITHDRAWAL_LIMIT_CORE_AVAILABLE,
    GAUGE_CREDIT_WITHDRAWAL_LIMIT_TOTAL,
};
use crate::{error::Error, platform_types::platform::Platform, rpc::core::CoreRPCLike};

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Pool withdrawal documents into transactions.
    ///
    /// Version 2 differs from version 1 only in the amount it pools up to: the smaller of the
    /// daily withdrawal limit and the Core-anchored limit, a stricter copy of Core's own asset
    /// unlock rule read from Core's credit pool balances. Platform's own accounting can grant
    /// more than Core will mine (an asset lock published to Platform after Core mined it, the
    /// epoch Core rewards minted in one block); an unlock over Core's limit waits unmined,
    /// expires and is re-signed, and while Core's mempool holds more than the limit, Core
    /// InstantSend-locks no withdrawal at all. What the Core side holds back stays queued on
    /// Platform instead. It first reads the Core blocks the chain locked height passed
    /// (`scan_core_blocks_for_withdrawals`).
    pub(super) fn pool_withdrawals_into_transactions_queue_v2(
        &self,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        // Bring the Core blocks up to date first, every block whether or not anything is
        // queued: their credit pool balances feed the Core-anchored limit below, and a long
        // jump of the chain locked height is read over several blocks.
        self.scan_core_blocks_for_withdrawals(block_info, transaction, platform_version)?;

        self.pool_withdrawals_up_to_limit_v1(
            block_info,
            |available, daily_maximum| {
                // Computed whenever withdrawals are queued, so its gauge stays current. Once the
                // scan has recorded the band and the chain locked height, it reads state only.
                let core_anchored_withdrawal_limit = self
                    .calculate_core_anchored_withdrawal_limit(
                        block_info,
                        transaction,
                        platform_version,
                    )?;

                tracing::trace!(
                    core_anchored_withdrawal_limit,
                    "Calculated Core-anchored withdrawal limit"
                );

                let current_withdrawal_limit = available.min(core_anchored_withdrawal_limit);

                // Store prometheus metrics: what may be pooled, as in version 1, and the Core
                // side on its own.
                gauge!(GAUGE_CREDIT_WITHDRAWAL_LIMIT_AVAILABLE)
                    .set(current_withdrawal_limit as f64);
                gauge!(GAUGE_CREDIT_WITHDRAWAL_LIMIT_TOTAL).set(daily_maximum as f64);
                gauge!(GAUGE_CREDIT_WITHDRAWAL_LIMIT_CORE_AVAILABLE)
                    .set(core_anchored_withdrawal_limit as f64);

                Ok(current_withdrawal_limit)
            },
            transaction,
            platform_version,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::setup::TestPlatformBuilder;
    use dpp::block::epoch::Epoch;
    use dpp::dash_to_credits;
    use dpp::dashcore::consensus::Decodable;
    use dpp::dashcore::transaction::special_transaction::asset_unlock::unqualified_asset_unlock::AssetUnlockBaseTransactionInfo;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::data_contracts::SystemDataContract;
    use dpp::identifier::Identifier;
    use dpp::identity::core_script::CoreScript;
    use dpp::platform_value::platform_value;
    use dpp::system_data_contracts::load_system_data_contract;
    use dpp::system_data_contracts::withdrawals_contract;
    use dpp::system_data_contracts::withdrawals_contract::v1::document_types::withdrawal;
    use dpp::tests::fixtures::get_withdrawal_document_fixture;
    use dpp::withdrawal::Pooling;
    use drive::config::DEFAULT_QUERY_LIMIT;
    use drive::drive::system::core_fork_activations::CoreFork;
    use drive::util::test_helpers::setup::{setup_document, setup_system_data_contract};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// Version 2 is frozen: the last protocol version that selects it.
    fn version_15() -> &'static PlatformVersion {
        PlatformVersion::get(15).expect("expected protocol version 15")
    }

    /// What `pool` pooled and asked of Core.
    struct PoolingOutcome {
        /// How many of the two withdrawals were pooled.
        pooled: usize,
        /// How many credit pool balances were asked of Core.
        credit_pool_balance_reads: usize,
        /// How many coinbase payload versions were asked of Core.
        coinbase_payload_version_reads: usize,
        /// The asset unlock payload versions of the pooled transactions, in queue order.
        payload_versions: Vec<u8>,
    }

    /// Pools two queued withdrawals of `amount` credits each through the dispatcher, at
    /// `platform_version`, against a Core whose credit pool holds `pool_duffs` at every height
    /// and where V24 is not active, in a block transaction that holds V24's record when
    /// `v24_recorded`, as it does once `update_core_info` has recorded V24 earlier in the block.
    fn pool(
        platform_version: &PlatformVersion,
        amount: u64,
        pool_duffs: u64,
        v24_recorded: bool,
    ) -> PoolingOutcome {
        let mut platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(platform_version.protocol_version)
            .build_with_mock_rpc()
            .set_initial_state_structure();

        let balance_reads = Arc::new(AtomicUsize::new(0));
        let mut core_rpc = MockCoreRPCLike::new();
        let reads = balance_reads.clone();
        core_rpc
            .expect_get_credit_pool_balance()
            .returning(move |_| {
                reads.fetch_add(1, Ordering::SeqCst);
                Ok(pool_duffs)
            });
        let coinbase_reads = Arc::new(AtomicUsize::new(0));
        let reads = coinbase_reads.clone();
        core_rpc
            .expect_get_coinbase_payload_version()
            .returning(move |_| {
                reads.fetch_add(1, Ordering::SeqCst);
                Ok(Some(3))
            });
        platform.core_rpc = core_rpc;

        let transaction = platform.drive.grove.start_transaction();
        if v24_recorded {
            platform
                .drive
                .store_core_fork_activation_height(
                    CoreFork::V24,
                    10_000,
                    Some(&transaction),
                    PlatformVersion::latest(),
                )
                .expect("expected to record V24");
        }

        let block_info = BlockInfo {
            time_ms: 1,
            height: 1,
            core_height: 10_000,
            epoch: Epoch::default(),
        };

        let data_contract =
            load_system_data_contract(SystemDataContract::Withdrawals, platform_version)
                .expect("to load system data contract");
        setup_system_data_contract(&platform.drive, &data_contract, Some(&transaction));
        let document_type = data_contract
            .document_type_for_name(withdrawal::NAME)
            .expect("expected to get document type");

        for transaction_index in [1u64, 2] {
            let document = get_withdrawal_document_fixture(
                &data_contract,
                Identifier::new([1u8; 32]),
                platform_value!({
                    "amount": amount,
                    "coreFeePerByte": 1u32,
                    "pooling": Pooling::Never as u8,
                    "outputScript": CoreScript::from_bytes((0..23).collect::<Vec<u8>>()),
                    "status": withdrawals_contract::WithdrawalStatus::QUEUED as u8,
                    "transactionIndex": transaction_index,
                }),
                None,
                platform_version.protocol_version,
            )
            .expect("expected withdrawal document");
            setup_document(
                &platform.drive,
                &document,
                &data_contract,
                document_type,
                Some(&transaction),
            );
        }

        let platform_state = platform.state.load();
        platform
            .pool_withdrawals_into_transactions_queue(
                &block_info,
                &platform_state,
                &platform_state,
                Some(&transaction),
                platform_version,
            )
            .expect("to pool withdrawal documents into transactions");

        let pooled = platform
            .drive
            .fetch_oldest_withdrawal_documents_by_status(
                withdrawals_contract::WithdrawalStatus::POOLED.into(),
                DEFAULT_QUERY_LIMIT,
                Some(&transaction),
                platform_version,
            )
            .expect("to fetch withdrawal documents")
            .len();
        let payload_versions = platform
            .drive
            .dequeue_untied_withdrawal_transactions(
                16,
                Some(&transaction),
                &mut vec![],
                platform_version,
            )
            .expect("expected to read the queued withdrawal transactions")
            .iter()
            .map(|(_, bytes)| {
                AssetUnlockBaseTransactionInfo::consensus_decode(&mut bytes.as_slice())
                    .expect("expected an untied asset unlock transaction")
                    .base_payload
                    .version
            })
            .collect();
        PoolingOutcome {
            pooled,
            credit_pool_balance_reads: balance_reads.load(Ordering::SeqCst),
            coinbase_payload_version_reads: coinbase_reads.load(Ordering::SeqCst),
            payload_versions,
        }
    }

    #[test]
    fn should_pool_what_fits_both_the_daily_limit_and_cores_credit_pool() {
        // Plenty in Core's pool: both withdrawals pool.
        assert_eq!(pool(version_15(), 1000, 1_000_000_000_000, false).pooled, 2);
    }

    #[test]
    fn should_leave_queued_what_cores_credit_pool_could_not_give_up() {
        // A pool of 1 duff, 1,000 credits: it fits one 1,000 credit withdrawal, not two,
        // although the daily limit (2,000 Dash before any history) would allow both.
        assert_eq!(pool(version_15(), 1000, 1, false).pooled, 1);
        assert_eq!(pool(version_15(), 1000, 0, false).pooled, 0);
    }

    /// Through the dispatcher on both sides of the gate: version 1 (protocol version 13) pools
    /// on the daily limit alone, version 2 (14) also on Core's credit pool.
    #[test]
    fn should_hold_back_on_cores_credit_pool_only_from_protocol_version_14() {
        let version_13 = PlatformVersion::get(13).expect("expected protocol version 13");
        let outcome = pool(version_13, 1000, 1, false);
        assert_eq!(outcome.pooled, 2);
        assert_eq!(outcome.credit_pool_balance_reads, 0);
        assert_eq!(outcome.coinbase_payload_version_reads, 0);
        assert_eq!(pool(version_15(), 1000, 1, false).pooled, 1);
    }

    /// While the oldest queued withdrawal does not fit Platform's own limit nothing pools,
    /// however much Core's pool admits, and the Core side is still read so its gauge stays
    /// current: the scan asks Core for 32 Core blocks from 10,000 - 576, the limit for the 17
    /// window starts and the chain locked height the scan has not recorded yet.
    #[test]
    fn should_pool_nothing_while_the_oldest_does_not_fit_the_daily_limit() {
        // 3,000 Dash each, over the flat 2,000 Dash before any history.
        let outcome = pool(
            version_15(),
            dash_to_credits!(3000),
            1_000_000_000_000,
            false,
        );
        assert_eq!(outcome.pooled, 0);
        assert_eq!(outcome.credit_pool_balance_reads, 50);
        assert_eq!(outcome.coinbase_payload_version_reads, 0);

        let outcome = pool(version_15(), 1000, 1_000_000_000_000, false);
        assert_eq!(outcome.pooled, 2);
        assert_eq!(outcome.credit_pool_balance_reads, 50);
        assert_eq!(outcome.coinbase_payload_version_reads, 0);
    }

    /// Pooling never asks Core whether V24 is active: from protocol version 15 the payload
    /// version comes from the Core fork record in Drive, so a block that pools withdrawals at
    /// an unchanged chain locked height does not depend on Core answering. Protocol version 14
    /// does not ask either.
    #[test]
    fn should_pool_without_asking_core_whether_v24_is_active() {
        let version_14 = PlatformVersion::get(14).expect("expected protocol version 14");
        let version_15 = version_15();

        assert_eq!(
            pool(version_14, 1000, 1_000_000_000_000, false).coinbase_payload_version_reads,
            0
        );
        assert_eq!(
            pool(version_15, 1000, 1_000_000_000_000, false).coinbase_payload_version_reads,
            0
        );
    }

    /// Pooling reads the Core fork record in the block's transaction, where `update_core_info`
    /// writes it earlier in the block that records V24: from protocol version 15 withdrawals
    /// pooled once V24 is recorded are version 2, and at protocol version 14 they stay version
    /// 1.
    #[test]
    fn should_pool_version_2_asset_unlocks_once_v24_is_recorded_in_the_block_transaction() {
        // 1 Dash each, above Core's dust threshold, which keeps a withdrawal at version 1.
        let payload_versions = |platform_version, v24_recorded| {
            pool(
                platform_version,
                dash_to_credits!(1),
                1_000_000_000_000,
                v24_recorded,
            )
            .payload_versions
        };
        let version_14 = PlatformVersion::get(14).expect("expected protocol version 14");
        let version_15 = version_15();

        assert_eq!(payload_versions(version_15, true), vec![2, 2]);
        assert_eq!(payload_versions(version_15, false), vec![1, 1]);
        assert_eq!(payload_versions(version_14, true), vec![1, 1]);
    }
}
