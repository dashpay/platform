use crate::error::Error;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::platform_types::platform::PlatformStateRef;
use dpp::block::block_info::BlockInfo;
use dpp::identity::identity_nonce::validate_identity_contract_nonce_against_stored;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::StateTransitionOwned;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;

pub(in crate::execution::validation::state_transition::state_transitions::batch) trait DocumentsBatchStateTransitionIdentityContractNonceV1
{
    fn validate_identity_contract_nonces_v1(
        &self,
        platform: &PlatformStateRef,
        block_info: &BlockInfo,
        tx: TransactionArg,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

impl DocumentsBatchStateTransitionIdentityContractNonceV1 for BatchTransition {
    fn validate_identity_contract_nonces_v1(
        &self,
        platform: &PlatformStateRef,
        block_info: &BlockInfo,
        tx: TransactionArg,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        if let Err(error) = self.validate_batch_count_v1(platform_version) {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                error.into(),
            ));
        }

        // Each item is charged its own read against the batch's starting state, even
        // when another item uses the same contract. Nothing is merged during validation.
        let identity_id = self.owner_id();
        for transition in self.transitions_iter() {
            let revision_nonce = transition.identity_contract_nonce();
            let (existing_nonce, fee) = platform.drive.fetch_identity_contract_nonce_with_fees(
                identity_id.to_buffer(),
                transition.data_contract_id().to_buffer(),
                block_info,
                true,
                tx,
                platform_version,
            )?;

            execution_context.add_operation(ValidationOperation::PrecalculatedOperation(fee));

            let result = validate_identity_contract_nonce_against_stored(
                existing_nonce,
                revision_nonce,
                identity_id,
            );
            if !result.is_valid() {
                return Ok(result);
            }
        }

        if let Err(error) = self.validate_batch_nonce_order_v1() {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                error.into(),
            ));
        }
        Ok(SimpleConsensusValidationResult::new())
    }
}
