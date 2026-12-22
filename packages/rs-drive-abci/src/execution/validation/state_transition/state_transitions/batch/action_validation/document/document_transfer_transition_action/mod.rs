use dpp::block::block_info::BlockInfo;
use dpp::identifier::Identifier;

use dpp::validation::SimpleConsensusValidationResult;
use drive::state_transition_action::batch::batched_transition::document_transition::document_transfer_transition_action::DocumentTransferTransitionAction;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;
use crate::error::Error;
use crate::error::execution::ExecutionError;
use crate::execution::types::execution_operation::{RetrieveIdentityInfo, ValidationOperation};
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::batch::action_validation::document::document_transfer_transition_action::state_v0::DocumentTransferTransitionActionStateValidationV0;
use crate::execution::validation::state_transition::batch::action_validation::document::document_transfer_transition_action::state_v1::DocumentTransferTransitionActionStateValidationV1;
use crate::execution::validation::state_transition::batch::action_validation::document::document_transfer_transition_action::state_v2::DocumentTransferTransitionActionStateValidationV2;
use crate::execution::validation::state_transition::batch::action_validation::document::document_transfer_transition_action::advanced_structure_v0::DocumentTransferTransitionActionStructureValidationV0;
use crate::platform_types::platform::PlatformStateRef;

mod advanced_structure_v0;
mod state_v0;
mod state_v1;
mod state_v2;

pub trait DocumentTransferTransitionActionValidation {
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

impl DocumentTransferTransitionActionValidation for DocumentTransferTransitionAction {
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
            .document_transfer_transition_structure_validation
        {
            0 => self.validate_structure_v0(owner_id, platform_version),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "DocumentTransferTransitionAction::validate_structure".to_string(),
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
            .document_transfer_transition_state_validation
        {
            0 => self.validate_state_v0(
                platform,
                owner_id,
                block_info,
                execution_context,
                transaction,
                platform_version,
            ),
            // V1 lets a document type's permissions decide the transfer first, and refuses a
            // recipient that is no identity (protocol version 16)
            1 => self.validate_state_v1(
                platform,
                owner_id,
                block_info,
                execution_context,
                transaction,
                platform_version,
            ),
            // V2 also lets a contract with code take documents of its own types (protocol
            // version 17)
            2 => self.validate_state_v2(
                platform,
                owner_id,
                block_info,
                execution_context,
                transaction,
                platform_version,
            ),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "DocumentTransferTransitionAction::validate_state".to_string(),
                known_versions: vec![0, 1, 2],
                received: version,
            })),
        }
    }
}

/// What check tx reserves, on top of the estimated fee of a batch whose state it does not
/// validate, for one document transfer in it: the read of whether its recipient is an identity,
/// which the block bills on every transfer it accepts. It follows the generation of the
/// transfer's state validation, which makes the read.
///
/// # Parameters
/// * `platform_version`: Selects the generation of the transfer's state validation.
///
/// # Returns
/// * `Ok(Some(ValidationOperation))`: the operation `validate_identity_exists` bills.
/// * `Ok(None)` where the transfer's state validation reads no recipient, before protocol
///   version 16.
/// * `Err(Error)` when the generation is unknown.
pub(in crate::execution::validation::state_transition) fn transfer_recipient_reservation(
    platform_version: &PlatformVersion,
) -> Result<Option<ValidationOperation>, Error> {
    match platform_version
        .drive_abci
        .validation_and_processing
        .state_transitions
        .batch_state_transition
        .document_transfer_transition_state_validation
    {
        0 => Ok(None),
        1 | 2 => Ok(Some(ValidationOperation::RetrieveIdentity(
            RetrieveIdentityInfo::only_revision(),
        ))),
        version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
            method: "transfer_recipient_reservation".to_string(),
            known_versions: vec![0, 1, 2],
            received: version,
        })),
    }
}
