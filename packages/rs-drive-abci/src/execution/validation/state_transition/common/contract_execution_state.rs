use crate::error::Error;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use dpp::block::block_info::BlockInfo;
use dpp::identifier::Identifier;
use dpp::smart_contract::state::ContractExecutionState;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::grovedb::TransactionArg;

/// What is kept about the code of a contract. `None` for a contract without code, whose writes
/// cost what they did before contracts could have any, and before protocol version 17.
pub(in crate::execution) fn fetch_execution_state_of_contract(
    drive: &Drive,
    contract_id: Identifier,
    block_info: &BlockInfo,
    execution_context: &mut StateTransitionExecutionContext,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<Option<ContractExecutionState>, Error> {
    if platform_version
        .drive
        .methods
        .smart_contract
        .state
        .is_none()
    {
        return Ok(None);
    }
    let mut operations = vec![];
    let state = drive.fetch_contract_execution_state(
        contract_id,
        transaction,
        &mut operations,
        platform_version,
    )?;
    if state.is_some() {
        execution_context.add_operation(ValidationOperation::PrecalculatedOperation(
            drive.calculate_fee(None, Some(operations), &block_info.epoch, platform_version)?,
        ));
    }
    Ok(state)
}
