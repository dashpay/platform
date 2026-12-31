use dpp::block::block_info::BlockInfo;
use dpp::consensus::basic::document::InvalidDocumentTypeError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV2Getters;
use dpp::data_contract::document_type::methods::DocumentTypeV0Methods;
use dpp::data_contract::document_type::property_constraints::DocumentSystemValues;
use dpp::document::{Document, DocumentV0Getters};
use dpp::identifier::Identifier;
use dpp::platform_value::Value;
use dpp::validation::SimpleConsensusValidationResult;
use drive::state_transition_action::batch::batched_transition::document_transition::document_delete_transition_action::DocumentDeleteTransitionAction;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_delete_transition_action::v0::DocumentDeleteTransitionActionAccessorsV0;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::batch::charge_list_reads;
use crate::execution::validation::state_transition::batch::action_validation::document::document_delete_transition_action::state_v0::fetch_owned_document;
use crate::execution::validation::state_transition::batch::transformer::v0::property_constraint_aggregates::read_delete_constraint_aggregates;
use crate::platform_types::platform::PlatformStateRef;

pub(in crate::execution::validation::state_transition::state_transitions::batch::action_validation) trait DocumentDeleteTransitionActionStateValidationV1 {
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

impl DocumentDeleteTransitionActionStateValidationV1 for DocumentDeleteTransitionAction {
    /// Protocol version 14: the checks of version 0 (the base transition, the stored
    /// document, its owner), then the document type's `deleteConstraints`, judged on the
    /// stored document with the `countOf` and `sumOf` totals they read as they will be once
    /// it is gone. The first rule the document breaks refuses the delete with
    /// `DocumentDeleteConstraintViolatedError` (40147), a state error, so the delete is paid
    /// and the nonce bumped. A type without delete rules reads nothing more than version 0.
    fn validate_state_v1(
        &self,
        platform: &PlatformStateRef,
        owner_id: Identifier,
        block_info: &BlockInfo,
        execution_context: &mut StateTransitionExecutionContext,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        let owned = fetch_owned_document(
            self,
            platform,
            owner_id,
            block_info,
            execution_context,
            transaction,
            platform_version,
        )?;
        let Some(document) = owned.data else {
            return Ok(SimpleConsensusValidationResult::new_with_errors(
                owned.errors,
            ));
        };

        // -->> Introduced in V1 <<--
        // The owner deleting its document, read as `$actorId` from `parse_property_constraints`
        // 2 (protocol version 16) only: inert for every earlier version this generation serves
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

/// The document type's `deleteConstraints`, judged on `document`, the stored document a delete by
/// `deleter_id` removes, with the `countOf` and `sumOf` totals they read as they will be once it
/// is gone: the first rule the document breaks refuses the delete with
/// `DocumentDeleteConstraintViolatedError` (40147). `$ownerId` reads the document's owner and
/// `$actorId` the deleter. A type without delete rules reads nothing.
#[allow(clippy::too_many_arguments)]
pub(in crate::execution::validation::state_transition::state_transitions::batch::action_validation::document) fn judge_delete_constraints(
    action: &DocumentDeleteTransitionAction,
    document: &Document,
    deleter_id: Identifier,
    platform: &PlatformStateRef,
    block_info: &BlockInfo,
    execution_context: &mut StateTransitionExecutionContext,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    let contract = &action.base().data_contract_fetch_info().contract;
    let document_type_name = action.base().document_type_name();
    // The caller found the type when it fetched the document; refused as it would be, never
    // let through
    let Some(document_type) = contract.document_type_optional_for_name(document_type_name) else {
        return Ok(SimpleConsensusValidationResult::new_with_error(
            InvalidDocumentTypeError::new(document_type_name.clone(), contract.id()).into(),
        ));
    };
    if document_type.delete_constraints().is_empty() {
        return Ok(SimpleConsensusValidationResult::new());
    }

    // The rules read the stored document, its owner and its times and heights, and the
    // totals read here, each billed, as they will be once the document is gone
    let data = Value::from(document.properties().clone());
    let aggregates = read_delete_constraint_aggregates(
        platform.drive,
        contract,
        document_type_name,
        document,
        &data,
        block_info,
        execution_context,
        transaction,
        platform_version,
    )?;
    // The delete is charged for the list elements the rules may look through in the stored
    // document, before any is judged. In place, inert before protocol version 16, where the
    // count is 0
    charge_list_reads(
        document_type
            .delete_constraint_list_reads(&data, platform_version)
            .map_err(Error::Protocol)?,
        execution_context,
        platform_version,
    );
    document_type
        .validate_delete_constraints(
            document.id(),
            &data,
            &DocumentSystemValues {
                aggregates: Some(aggregates),
                consensus: true,
                actor_id: Some(deleter_id),
                ..DocumentSystemValues::of_document(document)
            },
            platform_version,
        )
        .map_err(Error::Protocol)
}
