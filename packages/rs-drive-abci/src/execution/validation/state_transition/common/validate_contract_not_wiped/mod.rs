use crate::error::Error;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use dpp::block::block_info::BlockInfo;
use dpp::consensus::state::smart_contract::SmartContractStoppedError;
use dpp::identifier::Identifier;
use dpp::smart_contract::state::{ContractExecutionState, ContractStop};
use dpp::validation::SimpleConsensusValidationResult;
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

/// Refuses what would write a document of a contract the evonodes wiped, or use a token it
/// issued: they are gone, though blocks may still be deleting them.
pub(in crate::execution) fn validate_contract_not_wiped(
    drive: &Drive,
    contract_id: Identifier,
    block_info: &BlockInfo,
    execution_context: &mut StateTransitionExecutionContext,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    let state = fetch_execution_state_of_contract(
        drive,
        contract_id,
        block_info,
        execution_context,
        transaction,
        platform_version,
    )?;
    let is_wiped = state.is_some_and(|state| state.v0().wiped);
    Ok(refuse_if_wiped(contract_id, is_wiped))
}

/// [`validate_contract_not_wiped`] for a transition whose fee is flat, whatever is read for it.
pub(in crate::execution) fn validate_contract_not_wiped_for_flat_fee(
    drive: &Drive,
    contract_id: Identifier,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    let is_wiped = drive.is_contract_wiped(contract_id, transaction, platform_version)?;
    Ok(refuse_if_wiped(contract_id, is_wiped))
}

/// The refusal of a write to a wiped contract, for a caller that read its state itself.
pub(in crate::execution) fn refuse_if_wiped(
    contract_id: Identifier,
    is_wiped: bool,
) -> SimpleConsensusValidationResult {
    if is_wiped {
        SimpleConsensusValidationResult::new_with_error(
            SmartContractStoppedError::new(contract_id, ContractStop::Wiped).into(),
        )
    } else {
        SimpleConsensusValidationResult::new()
    }
}
