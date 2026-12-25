use dpp::dashcore::Network;
use dpp::block::block_info::BlockInfo;
use dpp::identifier::Identifier;
use dpp::validation::SimpleConsensusValidationResult;
use drive::state_transition_action::batch::batched_transition::document_transition::document_create_transition_action::DocumentCreateTransitionAction;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;
use crate::error::Error;
use crate::error::execution::ExecutionError;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::batch::action_validation::document::document_create_transition_action::state_v0::DocumentCreateTransitionActionStateValidationV0;
use crate::execution::validation::state_transition::batch::action_validation::document::document_create_transition_action::state_v1::DocumentCreateTransitionActionStateValidationV1;
use crate::execution::validation::state_transition::batch::action_validation::document::document_create_transition_action::state_v2::DocumentCreateTransitionActionStateValidationV2;
use crate::execution::validation::state_transition::batch::action_validation::document::document_create_transition_action::state_v3::DocumentCreateTransitionActionStateValidationV3;
use crate::execution::validation::state_transition::batch::action_validation::document::document_create_transition_action::state_v4::DocumentCreateTransitionActionStateValidationV4;
use crate::execution::validation::state_transition::batch::action_validation::document::document_create_transition_action::advanced_structure_v0::DocumentCreateTransitionActionStructureValidationV0;
use crate::execution::validation::state_transition::batch::action_validation::document::document_create_transition_action::advanced_structure_v1::DocumentCreateTransitionActionStructureValidationV1;
use crate::execution::validation::state_transition::batch::action_validation::document::document_create_transition_action::advanced_structure_v2::DocumentCreateTransitionActionStructureValidationV2;
use crate::execution::validation::state_transition::batch::action_validation::document::document_create_transition_action::advanced_structure_v3::DocumentCreateTransitionActionStructureValidationV3;
use crate::execution::validation::state_transition::batch::action_validation::document::document_reference_validation::ConsumedLookupDocument;
use crate::platform_types::platform::PlatformStateRef;

mod advanced_structure_v0;
mod advanced_structure_v1;
mod advanced_structure_v2;
mod advanced_structure_v3;
mod state_v0;
mod state_v1;
mod state_v2;
mod state_v3;
mod state_v4;

pub trait DocumentCreateTransitionActionValidation {
    fn validate_structure(
        &self,
        owner_id: Identifier,
        block_info: &BlockInfo,
        network: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;

    /// Validates the create against state. From version 2 it also settles what a contested
    /// create pays into its contest: the fund to join it, which may be less than the most the
    /// contender stated. From version 2 (protocol version 14) too, the commitments the create
    /// reveals through a `refersTo` lookup whose reference declares `consume` are pushed onto
    /// `consumed_documents`, for the caller to delete with the create once it accepts it;
    /// earlier versions push nothing.
    #[allow(clippy::too_many_arguments)]
    fn validate_state(
        &mut self,
        platform: &PlatformStateRef,
        owner_id: Identifier,
        block_info: &BlockInfo,
        consumed_documents: &mut Vec<ConsumedLookupDocument>,
        execution_context: &mut StateTransitionExecutionContext,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

impl DocumentCreateTransitionActionValidation for DocumentCreateTransitionAction {
    fn validate_structure(
        &self,
        owner_id: Identifier,
        block_info: &BlockInfo,
        network: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .batch_state_transition
            .document_create_transition_structure_validation
        {
            0 => self.validate_structure_v0(owner_id, block_info, network, platform_version),
            // V1 introduces the cross-check that the prefunded voting balance names the same
            // contested vote poll that the document itself resolves to
            1 => self.validate_structure_v1(owner_id, block_info, network, platform_version),
            // V2 holds a decision proposal (protocol version 15) to the decision proposal fund,
            // a rule within the system limits and an end date one to four weeks away
            2 => self.validate_structure_v2(owner_id, block_info, network, platform_version),
            // V3 refuses a create a document type's permissions could not permit, read-free
            // (protocol version 16)
            3 => self.validate_structure_v3(owner_id, block_info, network, platform_version),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "DocumentCreateTransitionAction::validate_structure".to_string(),
                known_versions: vec![0, 1, 2, 3],
                received: version,
            })),
        }
    }

    fn validate_state(
        &mut self,
        platform: &PlatformStateRef,
        owner_id: Identifier,
        block_info: &BlockInfo,
        consumed_documents: &mut Vec<ConsumedLookupDocument>,
        execution_context: &mut StateTransitionExecutionContext,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .batch_state_transition
            .document_create_transition_state_validation
        {
            0 => self.validate_state_v0(
                platform,
                owner_id,
                block_info,
                execution_context,
                transaction,
                platform_version,
            ),
            // V1 introduces a validation that a contested document does not yet exist (and the
            //  cost for this operation)
            1 => self.validate_state_v1(
                platform,
                owner_id,
                block_info,
                execution_context,
                transaction,
                platform_version,
            ),
            // V2 introduces document reference validation (`refersTo`) on top of V1
            2 => self.validate_state_v2(
                platform,
                owner_id,
                block_info,
                consumed_documents,
                execution_context,
                transaction,
                platform_version,
            ),
            // V3 keeps a non-contested create from taking the index values of a live contest
            //  its index values do not decide, on top of V2
            3 => self.validate_state_v3(
                platform,
                owner_id,
                block_info,
                consumed_documents,
                execution_context,
                transaction,
                platform_version,
            ),
            // V4 lets a document type's permissions decide a create first (protocol version 16)
            4 => self.validate_state_v4(
                platform,
                owner_id,
                block_info,
                consumed_documents,
                execution_context,
                transaction,
                platform_version,
            ),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "DocumentCreateTransitionAction::validate_state".to_string(),
                known_versions: vec![0, 1, 2, 3, 4],
                received: version,
            })),
        }
    }
}
