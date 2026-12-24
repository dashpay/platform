use dpp::block::block_info::BlockInfo;
use dpp::identifier::Identifier;

use dpp::validation::SimpleConsensusValidationResult;
use drive::state_transition_action::batch::batched_transition::document_transition::document_replace_transition_action::DocumentReplaceTransitionAction;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;
use crate::error::Error;
use crate::error::execution::ExecutionError;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::batch::action_validation::document::document_replace_transition_action::state_v0::DocumentReplaceTransitionActionStateValidationV0;
use crate::execution::validation::state_transition::batch::action_validation::document::document_replace_transition_action::state_v1::DocumentReplaceTransitionActionStateValidationV1;
use crate::execution::validation::state_transition::batch::action_validation::document::document_replace_transition_action::state_v2::DocumentReplaceTransitionActionStateValidationV2;
use crate::execution::validation::state_transition::batch::action_validation::document::document_replace_transition_action::state_v3::DocumentReplaceTransitionActionStateValidationV3;
use crate::execution::validation::state_transition::batch::action_validation::document::document_replace_transition_action::advanced_structure_v0::DocumentReplaceTransitionActionStructureValidationV0;
use crate::execution::validation::state_transition::batch::action_validation::document::document_replace_transition_action::advanced_structure_v1::DocumentReplaceTransitionActionStructureValidationV1;
use crate::platform_types::platform::PlatformStateRef;

mod advanced_structure_v0;
mod advanced_structure_v1;
mod state_v0;
// Its condition inputs are read by the batch transformer too, which judges a barred owner's
// replace on the type's `retractedWhen`
pub(in crate::execution::validation::state_transition::state_transitions::batch) mod state_v1;
mod state_v2;
mod state_v3;

pub trait DocumentReplaceTransitionActionValidation {
    fn validate_structure(
        &self,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;

    fn validate_state(
        &mut self,
        platform: &PlatformStateRef,
        owner_id: Identifier,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

impl DocumentReplaceTransitionActionValidation for DocumentReplaceTransitionAction {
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
            .document_replace_transition_structure_validation
        {
            // The owner signs at every protocol version selecting generation 0: the transformer
            // refuses a replace by anyone else there
            0 => self.validate_structure_v0(owner_id, owner_id, platform_version),
            // V1 reads the stored owner the replace is written in the name of as the document's
            // owner (protocol version 16)
            1 => self.validate_structure_v1(owner_id, platform_version),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "DocumentReplaceTransitionAction::validate_structure".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }

    fn validate_state(
        &mut self,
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
            .document_replace_transition_state_validation
        {
            // The owner signs at every protocol version selecting generations 0 to 2: the
            // transformer refuses a replace by anyone else there
            0 => self.validate_state_v0(
                platform,
                owner_id,
                owner_id,
                block_info,
                execution_context,
                transaction,
                platform_version,
            ),
            // V1 introduces document reference validation (`refersTo`) on top of V0,
            // limited to the fields changed by the replace transition
            1 => self.validate_state_v1(
                platform,
                owner_id,
                owner_id,
                block_info,
                execution_context,
                transaction,
                platform_version,
            ),
            // V2 holds a replace that raises the summed property to the total its type keeps
            2 => self.validate_state_v2(
                platform,
                owner_id,
                owner_id,
                block_info,
                execution_context,
                transaction,
                platform_version,
            ),
            // V3 lets a document type's permissions decide a replace first, keeping the
            // document's listing unless the signer may reprice it (protocol version 16); the
            // replace is borrowed mutably to keep it
            3 => self.validate_state_v3(
                platform,
                owner_id,
                block_info,
                execution_context,
                transaction,
                platform_version,
            ),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "DocumentReplaceTransitionAction::validate_state".to_string(),
                known_versions: vec![0, 1, 2, 3],
                received: version,
            })),
        }
    }
}
