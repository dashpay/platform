use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::batch::action_validation::document::document_permissions::{
    judge_document_action, ActedOnVersions, DocumentPermissionResolver,
};
use crate::execution::validation::state_transition::batch::action_validation::document::document_replace_transition_action::state_v1::ReplaceConditionInputs;
use crate::execution::validation::state_transition::batch::action_validation::document::document_replace_transition_action::state_v2::DocumentReplaceTransitionActionStateValidationV2;
use crate::execution::validation::state_transition::batch::transformer::v0::property_constraint_aggregates::VersionData;
use crate::platform_types::platform::PlatformStateRef;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV2Getters;
use dpp::data_contract::document_type::permissions::{
    AuthorizationRequest, DocumentAction, DocumentTypePermissionsGetters, PriceEffect,
};
use dpp::data_contract::document_type::property_constraints::{
    data_with_stored_properties, DocumentSystemValues, StoredSystemValues, StoredVersion,
};
use dpp::document::property_names::PRICE;
use dpp::document::DocumentV0Getters;
use dpp::fee::Credits;
use dpp::identifier::Identifier;
use dpp::platform_value::btreemap_extensions::BTreeValueMapHelper;
use dpp::platform_value::Value;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_replace_transition_action::{
    DocumentReplaceTransitionAction, DocumentReplaceTransitionActionAccessorsV0,
};

pub(in crate::execution::validation::state_transition::state_transitions::batch::action_validation) trait DocumentReplaceTransitionActionStateValidationV3
{
    fn validate_state_v3(
        &mut self,
        platform: &PlatformStateRef,
        owner_id: Identifier,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

impl DocumentReplaceTransitionActionStateValidationV3 for DocumentReplaceTransitionAction {
    /// Protocol version 16: on a document type with `permissions`, the type's rules decide
    /// first whether `owner_id`, the signer, may replace the stored document, its listing kept
    /// unless the signer may also reprice it; then generation 2, judged with the stored
    /// document's owner as `$ownerId` and the signer as `$actorId`. On any other type the owner
    /// signs, as before, and generation 2 runs as it is.
    fn validate_state_v3(
        &mut self,
        platform: &PlatformStateRef,
        owner_id: Identifier,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        let contract_fetch_info = self.base().data_contract_fetch_info();
        let contract = &contract_fetch_info.contract;
        let document_type_name = self.base().document_type_name().clone();
        let Some(permissions) = contract
            .document_types()
            .get(&document_type_name)
            .and_then(|document_type| document_type.permissions())
        else {
            return self.validate_state_v2(
                platform,
                owner_id,
                owner_id,
                block_info,
                execution_context,
                transaction,
                platform_version,
            );
        };
        let judged =
            self.judged()
                .ok_or(Error::Execution(ExecutionError::CorruptedCodeExecution(
                "a replace on a type with permissions carries what the decision reads, which the \
                 transformer of protocol version 16 sets",
            )))?;
        let stored = &judged.stored;
        let stored_owner_id = stored.owner_id();
        let document_type = contract.document_type_for_name(&document_type_name)?;

        let written = Value::from(self.data().clone());
        let stored_properties = Value::from(stored.properties().clone());
        let data = data_with_stored_properties(written.clone(), stored_properties.clone());
        // The stored properties go into the data, so the system values carry the rest alone
        let system = DocumentSystemValues {
            consensus: true,
            ..self.condition_system_values(
                stored_owner_id,
                owner_id,
                Some(StoredVersion::without_properties(
                    StoredSystemValues::of_document(stored),
                )),
            )
        };
        let request = AuthorizationRequest {
            action: DocumentAction::Replace,
            actor_id: owner_id,
            owner_id: stored_owner_id,
            creator_id: stored.creator_id(),
            contract_owner_id: contract.owner_id(),
            change_set: Some(&judged.change_set),
            moderator_fields: document_type.moderator_changeable_fields(),
            acted_on: stored.properties(),
            data: &data,
            system: &system,
            stored: Some(stored),
            barred: false,
        };
        let versions = ActedOnVersions {
            written: Some(VersionData {
                id: self.base().id(),
                data: &written,
                owner_id: stored_owner_id,
            }),
            stored: Some(VersionData {
                id: stored.id(),
                data: &stored_properties,
                owner_id: stored_owner_id,
            }),
        };
        let bar = self.bar();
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
                &document_type_name,
                &request,
                bar,
                &mut resolver,
                platform_version,
            )?
        };
        if !decision.is_valid() {
            return Ok(SimpleConsensusValidationResult::new_with_errors(
                decision.errors,
            ));
        }
        // A replace carries only the type's properties, so the listing would end with it: kept
        // unless the signer may reprice the document
        let kept_price: Option<Credits> = match decision.data {
            Some(PriceEffect::Kept) => Some(
                stored
                    .properties()
                    .get_integer(PRICE)
                    .map_err(|error| Error::Protocol(error.into()))?,
            ),
            _ => None,
        };
        if let Some(price) = kept_price {
            self.keep_price(price);
        }

        self.validate_state_v2(
            platform,
            owner_id,
            stored_owner_id,
            block_info,
            execution_context,
            transaction,
            platform_version,
        )
    }
}
