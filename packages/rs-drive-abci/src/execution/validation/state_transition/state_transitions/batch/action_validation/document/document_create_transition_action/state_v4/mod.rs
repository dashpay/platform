use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::batch::action_validation::document::document_create_transition_action::state_v3::DocumentCreateTransitionActionStateValidationV3;
use crate::execution::validation::state_transition::batch::action_validation::document::document_permissions::{
    judge_document_action, ActedOnVersions, DocumentPermissionResolver,
};
use crate::execution::validation::state_transition::batch::action_validation::document::document_reference_validation::ConsumedLookupDocument;
use crate::execution::validation::state_transition::batch::transformer::v0::property_constraint_aggregates::VersionData;
use crate::platform_types::platform::PlatformStateRef;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV2Getters;
use dpp::data_contract::document_type::permissions::{
    AuthorizationRequest, DocumentAction, DocumentTypePermissionsGetters,
};
use dpp::data_contract::document_type::property_constraints::DocumentSystemValues;
use dpp::identifier::Identifier;
use dpp::platform_value::Value;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_create_transition_action::{
    DocumentCreateTransitionAction, DocumentCreateTransitionActionAccessorsV0,
};

pub(in crate::execution::validation::state_transition::state_transitions::batch::action_validation) trait DocumentCreateTransitionActionStateValidationV4
{
    #[allow(clippy::too_many_arguments)]
    fn validate_state_v4(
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

impl DocumentCreateTransitionActionStateValidationV4 for DocumentCreateTransitionAction {
    /// Protocol version 16: on a document type with `permissions`, the type's create rules
    /// decide first whether `owner_id`, the signer and the document's owner, may create it,
    /// before any of generation 3's returns for a contested create; then generation 3. A type
    /// without permissions is judged by generation 3 alone.
    fn validate_state_v4(
        &mut self,
        platform: &PlatformStateRef,
        owner_id: Identifier,
        block_info: &BlockInfo,
        consumed_documents: &mut Vec<ConsumedLookupDocument>,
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
            let change_set = self.change_set().ok_or(Error::Execution(
                ExecutionError::CorruptedCodeExecution(
                    "a create of a type with permissions carries its change set, which the \
                     transformer of protocol version 16 sets",
                ),
            ))?;
            let written = self.data();
            let data = Value::from(written.clone());
            let system = DocumentSystemValues {
                consensus: true,
                ..DocumentSystemValues::created_in_block(owner_id, block_info)
            };
            let request = AuthorizationRequest {
                action: DocumentAction::Create,
                actor_id: owner_id,
                owner_id,
                creator_id: None,
                contract_owner_id: contract.owner_id(),
                change_set: Some(change_set),
                moderator_fields: document_type.moderator_changeable_fields(),
                acted_on: written,
                data: &data,
                system: &system,
                stored: None,
                barred: false,
            };
            let versions = ActedOnVersions {
                written: Some(VersionData {
                    id: self.base().id(),
                    data: &data,
                    owner_id,
                }),
                stored: None,
            };
            let mut resolver = DocumentPermissionResolver::new(
                platform,
                block_info,
                contract,
                document_type,
                &system,
                versions,
                execution_context,
                transaction,
                platform_version,
            );
            let decision = judge_document_action(
                permissions,
                self.base().id(),
                document_type_name,
                &request,
                None,
                &mut resolver,
                platform_version,
            )?;
            if !decision.is_valid() {
                return Ok(SimpleConsensusValidationResult::new_with_errors(
                    decision.errors,
                ));
            }
        }
        self.validate_state_v3(
            platform,
            owner_id,
            block_info,
            consumed_documents,
            execution_context,
            transaction,
            platform_version,
        )
    }
}
