use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::batch::action_validation::document::document_erase_transition_action::advanced_structure_v0::DocumentEraseTransitionActionStructureValidationV0;
use crate::execution::validation::state_transition::batch::action_validation::document::document_erase_transition_action::state_v0::DocumentEraseTransitionActionStateValidationV0;
use crate::execution::validation::state_transition::batch::action_validation::document::document_erase_transition_action::state_v1::DocumentEraseTransitionActionStateValidationV1;
use crate::platform_types::platform::PlatformStateRef;
use dpp::block::block_info::BlockInfo;
use dpp::identifier::Identifier;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::batch::batched_transition::document_transition::document_erase_transition_action::DocumentEraseTransitionAction;

mod advanced_structure_v0;
mod erase_refund_recipient_reservation;
mod state_v0;
mod state_v1;

pub(in crate::execution::validation::state_transition) use erase_refund_recipient_reservation::erase_refund_recipient_reservation;

pub trait DocumentEraseTransitionActionValidation {
    fn validate_structure(
        &self,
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

impl DocumentEraseTransitionActionValidation for DocumentEraseTransitionAction {
    fn validate_structure(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .batch_state_transition
            .document_erase_transition_structure_validation
        {
            Some(0) => self.validate_structure_v0(),
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "DocumentEraseTransitionAction::validate_structure".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Execution(ExecutionError::VersionNotActive {
                method: "DocumentEraseTransitionAction::validate_structure".to_string(),
                known_versions: vec![0],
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
            .document_erase_transition_state_validation
        {
            Some(0) => self.validate_state_v0(
                platform,
                owner_id,
                block_info,
                execution_context,
                transaction,
                platform_version,
            ),
            // V1 lets a document type's permissions decide the first erase of a deleted document
            // (protocol version 16)
            Some(1) => self.validate_state_v1(
                platform,
                owner_id,
                block_info,
                execution_context,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "DocumentEraseTransitionAction::validate_state".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
            None => Err(Error::Execution(ExecutionError::VersionNotActive {
                method: "DocumentEraseTransitionAction::validate_state".to_string(),
                known_versions: vec![0, 1],
            })),
        }
    }
}
