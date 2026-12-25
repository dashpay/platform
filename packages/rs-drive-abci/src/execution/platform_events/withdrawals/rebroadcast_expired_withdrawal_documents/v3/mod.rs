use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::version::PlatformVersion;
use dpp::voting::emergency_switch::EmergencySwitch;
use drive::grovedb::Transaction;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Version 3 (protocol version 16) re-queues no expired withdrawal in a block where the
    /// `StopTransfersToCore` emergency switch is paused or off: an expired withdrawal stays
    /// expired, and is re-queued for signing once the pause has ended. In every other block it
    /// does what version 2 does.
    pub(super) fn rebroadcast_expired_withdrawal_documents_v3(
        &self,
        block_info: &BlockInfo,
        block_platform_state: &PlatformState,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        if block_platform_state
            .emergency_switch_blocks_at(EmergencySwitch::StopTransfersToCore, block_info.time_ms)
        {
            return Ok(());
        }
        self.rebroadcast_expired_withdrawal_documents_v2(block_info, transaction, platform_version)
    }
}

#[cfg(test)]
mod tests {
    use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
    use crate::test::helpers::setup::TestPlatformBuilder;
    use dpp::block::block_info::BlockInfo;
    use dpp::block::epoch::Epoch;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::data_contracts::withdrawals_contract::v1::document_types::withdrawal;
    use dpp::data_contracts::withdrawals_contract::WithdrawalStatus;
    use dpp::data_contracts::SystemDataContract;
    use dpp::identity::core_script::CoreScript;
    use dpp::platform_value::platform_value;
    use dpp::prelude::Identifier;
    use dpp::system_data_contracts::load_system_data_contract;
    use dpp::tests::fixtures::get_withdrawal_document_fixture;
    use dpp::version::PlatformVersion;
    use dpp::voting::emergency_switch::{EmergencySwitch, EmergencySwitchStatus};
    use dpp::withdrawal::{Pooling, WithdrawalTransactionIndex};
    use drive::config::DEFAULT_QUERY_LIMIT;
    use drive::drive::identity::withdrawals::paths::get_withdrawal_transactions_broadcasted_path;
    use drive::grovedb::Element;
    use drive::util::test_helpers::setup::{setup_document, setup_system_data_contract};

    const NOW: u64 = 1_800_000_000_000;
    const TRANSACTION_INDEX: WithdrawalTransactionIndex = 50;

    /// While transfers to Core are paused an expired withdrawal stays expired; once the pause
    /// has ended it is re-queued for signing.
    #[test]
    fn should_leave_an_expired_withdrawal_expired_while_transfers_to_core_are_paused() {
        let platform_version = PlatformVersion::latest();
        let platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_initial_state_structure();
        let transaction = platform.drive.grove.start_transaction();
        let data_contract =
            load_system_data_contract(SystemDataContract::Withdrawals, platform_version)
                .expect("to load system data contract");
        setup_system_data_contract(&platform.drive, &data_contract, Some(&transaction));
        let document = get_withdrawal_document_fixture(
            &data_contract,
            Identifier::new([7u8; 32]),
            platform_value!({
                "amount": 100_000_000u64,
                "coreFeePerByte": 1u32,
                "pooling": Pooling::Never as u8,
                "outputScript": CoreScript::new_p2pkh([0x11; 20]),
                "status": WithdrawalStatus::EXPIRED as u8,
                "transactionIndex": TRANSACTION_INDEX,
                "transactionSignHeight": 1_000u64,
            }),
            None,
            platform_version.protocol_version,
        )
        .expect("expected withdrawal document");
        setup_document(
            &platform.drive,
            &document,
            &data_contract,
            data_contract
                .document_type_for_name(withdrawal::NAME)
                .expect("expected to get document type"),
            Some(&transaction),
        );
        platform
            .drive
            .grove_insert_if_not_exists(
                get_withdrawal_transactions_broadcasted_path()
                    .as_slice()
                    .into(),
                &TRANSACTION_INDEX.to_be_bytes(),
                Element::Item(vec![0xAB; 64], None),
                Some(&transaction),
                None,
                &platform_version.drive,
            )
            .expect("expected to store the untied transaction bytes");
        let count_in = |status: WithdrawalStatus| {
            platform
                .drive
                .fetch_oldest_withdrawal_documents_by_status(
                    status.into(),
                    DEFAULT_QUERY_LIMIT,
                    Some(&transaction),
                    platform_version,
                )
                .expect("expected to fetch withdrawal documents by status")
                .len()
        };
        let block_info = BlockInfo {
            time_ms: NOW,
            height: 10,
            core_height: 2_000,
            epoch: Epoch::default(),
        };

        let running = PlatformState::clone(&platform.state.load());
        let mut paused = running.clone();
        paused.set_emergency_switch_status(
            EmergencySwitch::StopTransfersToCore,
            EmergencySwitchStatus::default()
                .advance(1, 4, NOW, platform_version)
                .expect("advances"),
        );

        platform
            .rebroadcast_expired_withdrawal_documents(
                &block_info,
                &running,
                &paused,
                &transaction,
                platform_version,
            )
            .expect("expected the paused step to return");
        assert_eq!(count_in(WithdrawalStatus::EXPIRED), 1);

        platform
            .rebroadcast_expired_withdrawal_documents(
                &block_info,
                &running,
                &running,
                &transaction,
                platform_version,
            )
            .expect("expected to process expired withdrawals");
        assert_eq!(count_in(WithdrawalStatus::EXPIRED), 0);
        assert_eq!(count_in(WithdrawalStatus::BROADCASTED), 1);
    }
}
