use crate::error::Error;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use dpp::block::block_info::BlockInfo;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::error::Error as DriveError;
use drive::fees::op::LowLevelDriveOperation;

/// Charge the reads before returning the validation outcome, including a duplicate.
pub(in crate::execution::validation::state_transition::state_transitions) fn validate_uniqueness_with_fee(
    drive: &Drive,
    block_info: &BlockInfo,
    execution_context: &mut StateTransitionExecutionContext,
    validate: impl FnOnce(
        &mut Vec<LowLevelDriveOperation>,
    ) -> Result<SimpleConsensusValidationResult, DriveError>,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    let mut operations = Vec::new();
    let result = validate(&mut operations)?;
    if !operations.is_empty() {
        let fee =
            drive.calculate_fee(None, Some(operations), &block_info.epoch, platform_version)?;
        execution_context.add_operation(ValidationOperation::PrecalculatedOperation(fee));
    }
    Ok(result)
}
