use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::batch::action_validation::document::document_update_price_transition_action::state_v0::DocumentUpdatePriceTransitionActionStateValidationV0;
use crate::execution::validation::state_transition::batch::action_validation::document::document_permissions::judge_asset_action;
use crate::platform_types::platform::PlatformStateRef;
use dpp::block::block_info::BlockInfo;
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
use drive::state_transition_action::batch::batched_transition::document_transition::document_update_price_transition_action::{
    DocumentUpdatePriceTransitionAction, DocumentUpdatePriceTransitionActionAccessorsV0,
};

pub(in crate::execution::validation::state_transition::state_transitions::batch::action_validation) trait DocumentUpdatePriceTransitionActionStateValidationV1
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

impl DocumentUpdatePriceTransitionActionStateValidationV1 for DocumentUpdatePriceTransitionAction {
    /// Protocol version 16: on a document type with `permissions`, the type's rules decide
    /// first whether `owner_id`, the signer, may make the price update, reading roles and totals
    /// billed to the transition; then generation 0. On any other type generation 0 alone.
    fn validate_state_v1(
        &self,
        platform: &PlatformStateRef,
        owner_id: Identifier,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        let contract_fetch_info = self.base().data_contract_fetch_info();
        let contract = &contract_fetch_info.contract;
        let document_type_name = self.base().document_type_name();
        if let Some(permissions) = contract
            .document_types()
            .get(document_type_name)
            .and_then(|document_type| document_type.permissions())
        {
            let document_type = contract.document_type_for_name(document_type_name)?;
            let stored = self.stored_document().ok_or(Error::Execution(
                ExecutionError::CorruptedCodeExecution(
                    "an action on a type with permissions carries the stored document, which \
                     the transformer of protocol version 16 sets",
                ),
            ))?;
            let decision = judge_asset_action(
                permissions,
                contract,
                document_type,
                DocumentAction::UpdatePrice,
                owner_id,
                stored,
                self.document(),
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
        // The document keeps its owner, whose unique index entries it holds
        self.validate_state_v0(
            platform,
            owner_id,
            self.document().owner_id(),
            block_info,
            execution_context,
            transaction,
            platform_version,
        )
    }
}
