use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::batch::action_validation::document::document_transfer_transition_action::state_v0::DocumentTransferTransitionActionStateValidationV0;
use crate::execution::validation::state_transition::batch::action_validation::document::document_permissions::judge_asset_action;
use crate::execution::validation::state_transition::common::validate_identity_exists::validate_identity_exists;
use crate::platform_types::platform::PlatformStateRef;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::state::identity::RecipientIdentityDoesNotExistError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::permissions::{
    DocumentAction, DocumentTypePermissionsGetters,
};
use dpp::document::DocumentV0Getters;
use dpp::identifier::Identifier;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_transfer_transition_action::{
    DocumentTransferTransitionAction, DocumentTransferTransitionActionAccessorsV0,
};

pub(in crate::execution::validation::state_transition::state_transitions::batch::action_validation) trait DocumentTransferTransitionActionStateValidationV1
{
    fn validate_state_v1(
        &self,
        platform: &PlatformStateRef,
        owner_id: Identifier,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

impl DocumentTransferTransitionActionStateValidationV1 for DocumentTransferTransitionAction {
    /// Protocol version 16: on a document type with `permissions`, the type's rules decide
    /// first whether `owner_id`, the signer, may make the transfer, reading roles and totals
    /// billed to the transition. Then, on every type, generation 0, and last the recipient,
    /// which the document names as its owner, must be an identity: the read is billed, and a
    /// transfer to any other identifier is refused with `RecipientIdentityDoesNotExistError`.
    fn validate_state_v1(
        &self,
        platform: &PlatformStateRef,
        owner_id: Identifier,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        let validation_result = validate_state_but_the_recipient(
            self,
            platform,
            owner_id,
            block_info,
            execution_context,
            transaction,
            platform_version,
        )?;
        if !validation_result.is_valid() {
            return Ok(validation_result);
        }

        let recipient_id = self.document().owner_id();
        if !validate_identity_exists(
            platform.drive,
            &recipient_id,
            execution_context,
            transaction,
            platform_version,
        )? {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                RecipientIdentityDoesNotExistError::new(recipient_id).into(),
            ));
        }
        Ok(SimpleConsensusValidationResult::new())
    }
}

/// What generation 1 checks before the recipient: the rules of a type with `permissions`, then
/// generation 0.
pub(super) fn validate_state_but_the_recipient(
    transfer: &DocumentTransferTransitionAction,
    platform: &PlatformStateRef,
    owner_id: Identifier,
    block_info: &BlockInfo,
    execution_context: &mut StateTransitionExecutionContext,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    let contract_fetch_info = transfer.base().data_contract_fetch_info();
    let contract = &contract_fetch_info.contract;
    let document_type_name = transfer.base().document_type_name();
    if let Some(permissions) = contract
        .document_types()
        .get(document_type_name)
        .and_then(|document_type| document_type.permissions())
    {
        let document_type = contract.document_type_for_name(document_type_name)?;
        let stored = transfer.stored_document().ok_or(Error::Execution(
            ExecutionError::CorruptedCodeExecution(
                "an action on a type with permissions carries the stored document, which \
                 the transformer of protocol version 16 sets",
            ),
        ))?;
        let decision = judge_asset_action(
            permissions,
            contract,
            document_type,
            DocumentAction::Transfer,
            owner_id,
            stored,
            transfer.document(),
            platform,
            block_info,
            execution_context,
            transaction,
            platform_version,
        )?;
        if !decision.is_valid() {
            return Ok(decision);
        }
    }
    transfer.validate_state_v0(
        platform,
        owner_id,
        block_info,
        execution_context,
        transaction,
        platform_version,
    )
}
