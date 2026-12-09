use dpp::block::block_info::BlockInfo;
use dpp::identifier::Identifier;

use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::batch::batched_transition::document_transition::document_update_price_transition_action::DocumentUpdatePriceTransitionAction;
use crate::error::Error;
use crate::error::execution::ExecutionError;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::batch::action_validation::document::document_update_price_transition_action::state_v0::DocumentUpdatePriceTransitionActionStateValidationV0;
use crate::execution::validation::state_transition::batch::action_validation::document::document_update_price_transition_action::state_v1::DocumentUpdatePriceTransitionActionStateValidationV1;
use crate::execution::validation::state_transition::batch::action_validation::document::document_update_price_transition_action::advanced_structure_v0::DocumentUpdatePriceTransitionActionStructureValidationV0;
use crate::platform_types::platform::PlatformStateRef;

mod advanced_structure_v0;
mod state_v0;
mod state_v1;

pub trait DocumentUpdatePriceTransitionActionValidation {
    fn validate_structure(
        &self,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;

    fn validate_state(
        &self,
        platform: &PlatformStateRef,
        owner_id: Identifier,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

impl DocumentUpdatePriceTransitionActionValidation for DocumentUpdatePriceTransitionAction {
    fn validate_structure(
        &self,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .batch_state_transition
            .document_update_price_transition_structure_validation
        {
            0 => self.validate_structure_v0(owner_id, platform_version),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "DocumentUpdatePriceTransitionAction::validate_structure".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }

    fn validate_state(
        &self,
        platform: &PlatformStateRef,
        owner_id: Identifier,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .batch_state_transition
            // Its own slot: every protocol version before 16 sets both it and the transfer's,
            // which this read before, to 0
            .document_update_price_transition_state_validation
        {
            0 => self.validate_state_v0(
                platform,
                owner_id,
                block_info,
                execution_context,
                transaction,
                platform_version,
            ),
            // V1 lets a document type's permissions decide the price update first (protocol
            // version 16)
            1 => self.validate_state_v1(
                platform,
                owner_id,
                block_info,
                execution_context,
                transaction,
                platform_version,
            ),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "DocumentUpdatePriceTransitionAction::validate_state".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}
