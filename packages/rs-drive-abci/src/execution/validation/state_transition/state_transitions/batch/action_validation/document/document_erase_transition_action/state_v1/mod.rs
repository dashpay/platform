use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::batch::action_validation::document::document_erase_transition_action::state_v0::{
    validate_erase_state, DocumentEraseTransitionActionStateValidationV0,
};
use crate::execution::validation::state_transition::batch::action_validation::document::document_permissions::{
    judge_document_action, ActedOnVersions, DocumentPermissionResolver,
};
use crate::execution::validation::state_transition::batch::transformer::v0::property_constraint_aggregates::VersionData;
use crate::platform_types::platform::PlatformStateRef;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV2Getters;
use dpp::data_contract::document_type::permissions::{
    AuthorizationRequest, DocumentAction, DocumentTypePermissionsGetters,
};
use dpp::data_contract::document_type::property_constraints::DocumentSystemValues;
use dpp::document::DocumentV0Getters;
use dpp::identifier::Identifier;
use dpp::platform_value::Value;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_erase_transition_action::v0::DocumentEraseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_erase_transition_action::DocumentEraseTransitionAction;

pub(in crate::execution::validation::state_transition::state_transitions::batch::action_validation) trait DocumentEraseTransitionActionStateValidationV1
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

impl DocumentEraseTransitionActionStateValidationV1 for DocumentEraseTransitionAction {
    /// Protocol version 16: generation 0, except that on a document type with `permissions`
    /// the first erase of a deleted document is decided by the type's rules, judged against
    /// the newest revision the document retains, in place of the comparison with its owner.
    /// An erasure's continuation stays unjudged.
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
        let Some(permissions) = contract
            .document_types()
            .get(document_type_name)
            .and_then(|document_type| document_type.permissions())
        else {
            return self.validate_state_v0(
                platform,
                owner_id,
                block_info,
                execution_context,
                transaction,
                platform_version,
            );
        };
        let document_type = contract.document_type_for_name(document_type_name)?;
        validate_erase_state(
            self,
            platform,
            owner_id,
            |execution_context, newest| {
                let data = Value::from(newest.properties().clone());
                let system = DocumentSystemValues {
                    consensus: true,
                    actor_id: Some(owner_id),
                    ..DocumentSystemValues::of_document(newest)
                };
                let request = AuthorizationRequest {
                    action: DocumentAction::Erase,
                    actor_id: owner_id,
                    owner_id: newest.owner_id(),
                    creator_id: newest.creator_id(),
                    contract_owner_id: contract.owner_id(),
                    change_set: None,
                    moderator_fields: document_type.moderator_changeable_fields(),
                    acted_on: newest.properties(),
                    data: &data,
                    system: &system,
                    stored: None,
                    barred: false,
                };
                // The delete already took the document out of every total, so they are read
                // as they stand: the newest revision as both the version written and the one
                // removed, which binds the filters to it and adds nothing
                let newest_version = VersionData {
                    id: newest.id(),
                    data: &data,
                    owner_id: newest.owner_id(),
                };
                let versions = ActedOnVersions {
                    written: Some(newest_version),
                    stored: Some(newest_version),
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
                    // The gate refuses a barred signer's erase before its action is built
                    None,
                    &mut resolver,
                    platform_version,
                )?;
                Ok(SimpleConsensusValidationResult::new_with_errors(
                    decision.errors,
                ))
            },
            block_info,
            execution_context,
            transaction,
            platform_version,
        )
    }
}
