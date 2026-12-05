use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::version::PlatformVersion;
use dpp::voting::emergency_switch::EmergencySwitch;
use drive::grovedb::TransactionArg;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Version 3 (protocol version 16) pools no withdrawal in a block where the
    /// `StopTransfersToCore` emergency switch is paused or off: a queued withdrawal stays
    /// queued, and is pooled once the pause has ended. The Core blocks the chain locked height
    /// passed are still read in such a block, as version 2 reads them first: the withdrawal
    /// limit is measured from their credit pool balances, and a pause must not leave a gap in
    /// them. In every other block it does what version 2 does.
    pub(super) fn pool_withdrawals_into_transactions_queue_v3(
        &self,
        block_info: &BlockInfo,
        block_platform_state: &PlatformState,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        if block_platform_state
            .emergency_switch_blocks_at(EmergencySwitch::StopTransfersToCore, block_info.time_ms)
        {
            return self.scan_core_blocks_for_withdrawals(
                block_info,
                transaction,
                platform_version,
            );
        }
        self.pool_withdrawals_into_transactions_queue_v2(block_info, transaction, platform_version)
    }
}

#[cfg(test)]
mod tests {
    use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::setup::TestPlatformBuilder;
    use dpp::block::block_info::BlockInfo;
    use dpp::block::epoch::Epoch;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::data_contracts::SystemDataContract;
    use dpp::identifier::Identifier;
    use dpp::identity::core_script::CoreScript;
    use dpp::platform_value::platform_value;
    use dpp::system_data_contracts::load_system_data_contract;
    use dpp::system_data_contracts::withdrawals_contract;
    use dpp::system_data_contracts::withdrawals_contract::v1::document_types::withdrawal;
    use dpp::tests::fixtures::get_withdrawal_document_fixture;
    use dpp::version::PlatformVersion;
    use dpp::voting::emergency_switch::{EmergencySwitch, EmergencySwitchStatus};
    use dpp::withdrawal::Pooling;
    use drive::config::DEFAULT_QUERY_LIMIT;
    use drive::util::test_helpers::setup::{setup_document, setup_system_data_contract};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    const NOW: u64 = 1_800_000_000_000;

    /// While transfers to Core are paused a queued withdrawal is not pooled and a pooled one is
    /// not given to the block to sign, and the Core blocks are still read; once the pause has
    /// ended both steps do their work on what waited.
    #[test]
    fn should_leave_withdrawals_where_they_are_while_transfers_to_core_are_paused() {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_initial_state_structure();
        let balance_reads = Arc::new(AtomicUsize::new(0));
        let mut core_rpc = MockCoreRPCLike::new();
        let reads = balance_reads.clone();
        core_rpc
            .expect_get_credit_pool_balance()
            .returning(move |_| {
                reads.fetch_add(1, Ordering::SeqCst);
                Ok(1_000_000_000_000)
            });
        core_rpc
            .expect_get_coinbase_payload_version()
            .returning(|_| Ok(Some(3)));
        platform.core_rpc = core_rpc;

        let transaction = platform.drive.grove.start_transaction();
        let block_info = BlockInfo {
            time_ms: NOW,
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
                    "amount": 1000u64,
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
        let count_in = |status: withdrawals_contract::WithdrawalStatus| {
            platform
                .drive
                .fetch_oldest_withdrawal_documents_by_status(
                    status.into(),
                    DEFAULT_QUERY_LIMIT,
                    Some(&transaction),
                    platform_version,
                )
                .expect("to fetch withdrawal documents")
                .len()
        };

        let running = PlatformState::clone(&platform.state.load());
        // A quarter of the evonodes flipped the switch an instant ago: paused for an hour.
        let mut paused = running.clone();
        paused.set_emergency_switch_status(
            EmergencySwitch::StopTransfersToCore,
            EmergencySwitchStatus::default()
                .advance(1, 4, NOW, platform_version)
                .expect("advances"),
        );
        assert!(paused.emergency_switch_blocks_at(EmergencySwitch::StopTransfersToCore, NOW));

        platform
            .pool_withdrawals_into_transactions_queue(
                &block_info,
                &running,
                &paused,
                Some(&transaction),
                platform_version,
            )
            .expect("expected the paused pooling step to return");
        assert_eq!(count_in(withdrawals_contract::WithdrawalStatus::QUEUED), 2);
        assert_eq!(count_in(withdrawals_contract::WithdrawalStatus::POOLED), 0);
        // The Core blocks the withdrawal limit is measured from were read all the same.
        assert!(balance_reads.load(Ordering::SeqCst) > 0);

        platform
            .pool_withdrawals_into_transactions_queue(
                &block_info,
                &running,
                &running,
                Some(&transaction),
                platform_version,
            )
            .expect("expected to pool the withdrawals");
        assert_eq!(count_in(withdrawals_contract::WithdrawalStatus::QUEUED), 0);
        assert_eq!(count_in(withdrawals_contract::WithdrawalStatus::POOLED), 2);

        let unsigned = platform
            .dequeue_and_build_unsigned_withdrawal_transactions(
                [7; 32],
                &block_info,
                &paused,
                Some(&transaction),
                platform_version,
            )
            .expect("expected the paused dequeue step to return");
        assert!(unsigned.is_empty());
        assert_eq!(count_in(withdrawals_contract::WithdrawalStatus::POOLED), 2);
        assert_eq!(
            count_in(withdrawals_contract::WithdrawalStatus::BROADCASTED),
            0
        );

        let unsigned = platform
            .dequeue_and_build_unsigned_withdrawal_transactions(
                [7; 32],
                &block_info,
                &running,
                Some(&transaction),
                platform_version,
            )
            .expect("expected to dequeue the withdrawals");
        assert_eq!(unsigned.into_iter().count(), 2);
        assert_eq!(
            count_in(withdrawals_contract::WithdrawalStatus::BROADCASTED),
            2
        );
    }
}
