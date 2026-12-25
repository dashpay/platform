use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::batch::action_validation::document::document_base_transaction_action::DocumentBaseTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::document::document_delete_transition_action::state_v1::{
    judge_delete_constraints, DocumentDeleteTransitionActionStateValidationV1,
};
use crate::execution::validation::state_transition::batch::action_validation::document::document_permissions::{
    judge_document_action, ActedOnVersions, DocumentPermissionResolver,
};
use crate::execution::validation::state_transition::batch::state::v0::fetch_documents::fetch_document_with_id;
use crate::execution::validation::state_transition::batch::transformer::v0::property_constraint_aggregates::VersionData;
use crate::platform_types::platform::PlatformStateRef;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::state::document::document_not_found_error::DocumentNotFoundError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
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
use drive::state_transition_action::batch::batched_transition::document_transition::document_delete_transition_action::v0::DocumentDeleteTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_delete_transition_action::DocumentDeleteTransitionAction;

pub(in crate::execution::validation::state_transition::state_transitions::batch::action_validation) trait DocumentDeleteTransitionActionStateValidationV2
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

impl DocumentDeleteTransitionActionStateValidationV2 for DocumentDeleteTransitionAction {
    /// Protocol version 16: on a document type with `permissions`, the stored document is
    /// fetched whoever owns it, the type's rules decide whether `owner_id`, the signer, may
    /// delete it, a signer barred by contract moderation only its own, and then the type's
    /// `deleteConstraints` judge the delete, `$ownerId` the stored owner and `$actorId` the
    /// signer. A type without permissions is judged by generation 1, owner check included.
    fn validate_state_v2(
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
            return self.validate_state_v1(
                platform,
                owner_id,
                block_info,
                execution_context,
                transaction,
                platform_version,
            );
        };
        let document_type = contract.document_type_for_name(document_type_name)?;

        let validation_result = self.base().validate_state(
            platform,
            owner_id,
            block_info,
            "delete",
            execution_context,
            transaction,
            platform_version,
        )?;
        if !validation_result.is_valid() {
            return Ok(validation_result);
        }
        let Some(document) = fetch_document_with_id(
            platform.drive,
            contract,
            document_type,
            self.base().id(),
            &block_info.epoch,
            execution_context,
            transaction,
            platform_version,
        )?
        else {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                ConsensusError::StateError(StateError::DocumentNotFoundError(
                    DocumentNotFoundError::new(self.base().id()),
                )),
            ));
        };

        let data = Value::from(document.properties().clone());
        let system = DocumentSystemValues {
            consensus: true,
            actor_id: Some(owner_id),
            ..DocumentSystemValues::of_document(&document)
        };
        let request = AuthorizationRequest {
            action: DocumentAction::Delete,
            actor_id: owner_id,
            owner_id: document.owner_id(),
            creator_id: document.creator_id(),
            contract_owner_id: contract.owner_id(),
            change_set: None,
            moderator_fields: document_type.moderator_changeable_fields(),
            acted_on: document.properties(),
            data: &data,
            system: &system,
            stored: None,
            barred: false,
        };
        let versions = ActedOnVersions {
            written: None,
            stored: Some(VersionData {
                id: document.id(),
                data: &data,
                owner_id: document.owner_id(),
            }),
        };
        let decision = {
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
            judge_document_action(
                permissions,
                self.base().id(),
                document_type_name,
                &request,
                self.bar(),
                &mut resolver,
                platform_version,
            )?
        };
        if !decision.is_valid() {
            return Ok(SimpleConsensusValidationResult::new_with_errors(
                decision.errors,
            ));
        }

        judge_delete_constraints(
            self,
            &document,
            owner_id,
            platform,
            block_info,
            execution_context,
            transaction,
            platform_version,
        )
    }
}
