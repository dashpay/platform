//! A block of state transitions without a chain around it.

use crate::execution::types::block_execution_context::v0::BlockExecutionContextV0;
use crate::execution::types::block_execution_context::BlockExecutionContext;
use crate::execution::types::block_fees::v0::BlockFeesV0;
use crate::execution::types::block_state_info::v0::BlockStateInfoV0;
use crate::execution::types::block_state_info::BlockStateInfo;
use crate::platform_types::block_proposal::BlockTransactions;
use crate::platform_types::epoch_info::v0::EpochInfoV0;
use crate::platform_types::epoch_info::EpochInfo;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::fast_forward_to_block::fast_forward_to_block;
use crate::test::helpers::setup::TempPlatform;
use dpp::block::block_info::BlockInfo;
use dpp::version::PlatformVersion;
use drive::grovedb::Transaction;

/// Runs what happens to smart contracts at the start of a block, their jobs and then the
/// transitions, and commits it. The credits of the whole platform are counted at the end.
///
/// The state then says that the block described by `block_info` was the last one.
pub fn run_block<'a>(
    platform: &TempPlatform<MockCoreRPCLike>,
    transitions: impl Into<BlockTransactions<'a>>,
    block_info: &BlockInfo,
) -> Vec<StateTransitionExecutionResult> {
    let transaction = platform.drive.grove.start_transaction();
    let results = run_block_in(platform, transitions, false, block_info, &transaction);
    platform
        .drive
        .grove
        .commit_transaction(transaction)
        .unwrap()
        .expect("expected to commit the block");
    platform
        .drive
        .cache
        .data_contracts
        .merge_and_clear_block_cache();
    fast_forward_to_block(
        platform,
        block_info.time_ms,
        block_info.height,
        block_info.core_height,
        block_info.epoch.index,
        false,
    );
    results
}

/// The same in a transaction, which is not committed. A block that is being proposed goes on
/// without the transitions its results refuse.
pub fn run_block_in<'a>(
    platform: &TempPlatform<MockCoreRPCLike>,
    transitions: impl Into<BlockTransactions<'a>>,
    proposing: bool,
    block_info: &BlockInfo,
    transaction: &Transaction,
) -> Vec<StateTransitionExecutionResult> {
    let state = platform.state.load().clone();
    let platform_version = PlatformVersion::get(state.current_protocol_version_in_consensus())
        .expect("expected the platform version of the state");

    platform
        .clear_drive_block_cache(platform_version)
        .expect("expected to clear the cache");
    let mut contract_fees = platform
        .process_contract_events(&state, block_info, transaction, platform_version)
        .expect("expected to process the events of contracts");
    contract_fees
        .checked_add_assign(
            platform
                .run_contract_jobs(&state, block_info, transaction, platform_version)
                .expect("expected to run the jobs of contracts"),
        )
        .expect("expected to add the fees of jobs");
    let processed = platform
        .process_raw_state_transitions(
            transitions,
            &state,
            block_info,
            transaction,
            platform_version,
            proposing,
            None,
        )
        .expect("expected to process the transitions");
    contract_fees
        .checked_add_assign(processed.aggregated_fees().clone())
        .expect("expected to add the fees of transitions");

    let previous_epoch_index = state
        .last_committed_block_info()
        .as_ref()
        .map(|_| state.last_committed_block_epoch().index);
    let is_epoch_change = previous_epoch_index != Some(block_info.epoch.index);
    let context = BlockExecutionContext::V0(BlockExecutionContextV0 {
        block_state_info: BlockStateInfo::V0(BlockStateInfoV0 {
            height: block_info.height,
            round: 0,
            block_time_ms: block_info.time_ms,
            previous_block_time_ms: state.last_committed_block_time_ms(),
            proposer_pro_tx_hash: Default::default(),
            core_chain_locked_height: block_info.core_height,
            block_hash: None,
            app_hash: None,
        }),
        epoch_info: EpochInfo::V0(EpochInfoV0 {
            current_epoch_index: block_info.epoch.index,
            previous_epoch_index: previous_epoch_index.filter(|_| is_epoch_change),
            is_epoch_change,
        }),
        unsigned_withdrawal_transactions: Default::default(),
        block_address_balance_changes: Default::default(),
        block_platform_state: (*state).clone(),
        proposer_results: None,
        consensus_params_record: None,
    });
    platform
        .process_block_fees_and_validate_sum_trees(
            &context,
            BlockFeesV0::from(contract_fees).into(),
            transaction,
            platform_version,
        )
        .expect("expected the credits of the platform to add up");
    processed.into_execution_results()
}
