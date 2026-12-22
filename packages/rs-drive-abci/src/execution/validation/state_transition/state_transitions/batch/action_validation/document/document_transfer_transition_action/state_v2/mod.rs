use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::batch::action_validation::document::document_transfer_transition_action::state_v1::validate_state_but_the_recipient;
use crate::execution::validation::state_transition::common::validate_contract_not_wiped::fetch_execution_state_of_contract;
use crate::execution::validation::state_transition::common::validate_identity_exists::validate_identity_exists;
use crate::platform_types::platform::PlatformStateRef;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::state::identity::RecipientIdentityDoesNotExistError;
use dpp::document::DocumentV0Getters;
use dpp::identifier::Identifier;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_transfer_transition_action::{
    DocumentTransferTransitionAction, DocumentTransferTransitionActionAccessorsV0,
};

pub(in crate::execution::validation::state_transition::state_transitions::batch::action_validation) trait DocumentTransferTransitionActionStateValidationV2
{
    fn validate_state_v2(
        &self,
        platform: &PlatformStateRef,
        owner_id: Identifier,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

impl DocumentTransferTransitionActionStateValidationV2 for DocumentTransferTransitionAction {
    /// Protocol version 17: generation 1, whose recipient may also be the contract the document
    /// belongs to, once it has code that runs. No other contract could do anything with the
    /// document.
    fn validate_state_v2(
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
        let is_contract_with_active_code = recipient_id == self.base().data_contract_id()
            && fetch_execution_state_of_contract(
                platform.drive,
                recipient_id,
                block_info,
                execution_context,
                transaction,
                platform_version,
            )?
            .is_some_and(|state| state.v0().active_version.is_some());
        if !is_contract_with_active_code
            && !validate_identity_exists(
                platform.drive,
                &recipient_id,
                execution_context,
                transaction,
                platform_version,
            )?
        {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                RecipientIdentityDoesNotExistError::new(recipient_id).into(),
            ));
        }
        Ok(SimpleConsensusValidationResult::new())
    }
}
