use crate::error::Error;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::batch::action_validation::document::document_base_transaction_action::DocumentBaseTransitionActionValidation;
use crate::execution::validation::state_transition::batch::state::fetch_keep_history_document_lifecycle::fetch_keep_history_document_lifecycle;
use crate::platform_types::platform::PlatformStateRef;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::basic::document::{
    InvalidDocumentTransitionActionError, InvalidDocumentTypeError,
};
use dpp::consensus::state::document::document_not_found_error::DocumentNotFoundError;
use dpp::consensus::state::document::document_owner_id_mismatch_error::DocumentOwnerIdMismatchError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::document::{Document, DocumentV0Getters};
use dpp::identifier::Identifier;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::drive::document::lifecycle::DocumentLifecycleState;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_erase_transition_action::v0::DocumentEraseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_erase_transition_action::DocumentEraseTransitionAction;

pub(in crate::execution::validation::state_transition::state_transitions::batch::action_validation) trait DocumentEraseTransitionActionStateValidationV0 {
    fn validate_state_v0(
        &self,
        platform: &PlatformStateRef,
        owner_id: Identifier,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

impl DocumentEraseTransitionActionStateValidationV0 for DocumentEraseTransitionAction {
    /// An erasure is authorized once, when it starts.
    ///
    /// A document that is merely deleted may only be committed to erasure by
    /// its owner. Once committed, the record left in state is itself the
    /// evidence that destruction was authorized, so any identity may submit the
    /// remaining chunks and pay for them: an owner who loses their keys, their
    /// funds or their permission can no longer strand a half-erased document.
    /// A document that is still current cannot be erased at all — deleting it
    /// is a separate intent, with its own permission and its own token cost.
    fn validate_state_v0(
        &self,
        platform: &PlatformStateRef,
        owner_id: Identifier,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        validate_erase_state(
            self,
            platform,
            owner_id,
            // The single ownership call site for an erase.
            |_, newest| {
                Ok(if newest.owner_id() != owner_id {
                    SimpleConsensusValidationResult::new_with_error(ConsensusError::StateError(
                        StateError::DocumentOwnerIdMismatchError(
                            DocumentOwnerIdMismatchError::new(
                                self.base().id(),
                                owner_id,
                                newest.owner_id(),
                            ),
                        ),
                    ))
                } else {
                    SimpleConsensusValidationResult::new()
                })
            },
            block_info,
            execution_context,
            transaction,
            platform_version,
        )
    }
}

/// The state validation of the erase `action` signed by `signer_id`, following the document's
/// lifecycle: a live document refused, a deleted one's first erase judged by
/// `judge_first_erase` on the newest revision it retains, an erasure's continuation let through
/// unjudged, and a missing document refused. Every path pays the erase's refund recipients.
#[allow(clippy::too_many_arguments)]
pub(in crate::execution::validation::state_transition::state_transitions::batch::action_validation::document) fn validate_erase_state(
    action: &DocumentEraseTransitionAction,
    platform: &PlatformStateRef,
    signer_id: Identifier,
    judge_first_erase: impl FnOnce(
        &mut StateTransitionExecutionContext,
        &Document,
    ) -> Result<SimpleConsensusValidationResult, Error>,
    block_info: &BlockInfo,
    execution_context: &mut StateTransitionExecutionContext,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    let validation_result = action.base().validate_state(
        platform,
        signer_id,
        block_info,
        "erase",
        execution_context,
        transaction,
        platform_version,
    )?;
    if !validation_result.is_valid() {
        return Ok(validation_result);
    }

    let contract_fetch_info = action.base().data_contract_fetch_info();
    let contract = &contract_fetch_info.contract;
    let document_type_name = action.base().document_type_name();
    let Some(document_type) = contract.document_type_optional_for_name(document_type_name) else {
        return Ok(SimpleConsensusValidationResult::new_with_error(
            InvalidDocumentTypeError::new(document_type_name.clone(), contract.id()).into(),
        ));
    };

    let lifecycle = fetch_keep_history_document_lifecycle(
        platform.drive,
        contract,
        document_type,
        action.base().id(),
        &block_info.epoch,
        execution_context,
        transaction,
        platform_version,
    )?;

    // Removing revisions credits whoever paid for each of them, and those
    // balance updates are applied after this transition's fee result is
    // formed, against identities that had nothing to do with it. The chunk
    // bound limits how many there can be; this is what pays for them. It is
    // billed on every path the erase can take, including the refusals,
    // because the estimate that admits the transition is formed before the
    // lifecycle is known.
    execution_context.add_operation(ValidationOperation::PrecalculatedOperation(
        platform
            .drive
            .erase_refund_recipient_cost(&block_info.epoch, platform_version)
            .map_err(Error::Drive)?,
    ));

    match lifecycle {
        DocumentLifecycleState::Active(_) => Ok(SimpleConsensusValidationResult::new_with_error(
            InvalidDocumentTransitionActionError::new(format!(
                "document {} must be deleted before it can be erased",
                action.base().id()
            ))
            .into(),
        )),
        DocumentLifecycleState::Deleted(newest) => judge_first_erase(execution_context, &newest),
        // A continuation of an erasure that is already committed: nothing
        // to authorize, because the committed record already carries the
        // authorization.
        DocumentLifecycleState::Erasing => Ok(SimpleConsensusValidationResult::new()),
        DocumentLifecycleState::Absent => Ok(SimpleConsensusValidationResult::new_with_error(
            ConsensusError::StateError(StateError::DocumentNotFoundError(
                DocumentNotFoundError::new(action.base().id()),
            )),
        )),
    }
}
