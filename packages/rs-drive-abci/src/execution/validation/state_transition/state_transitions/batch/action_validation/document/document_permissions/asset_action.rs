use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::batch::action_validation::document::document_permissions::{
    judge_document_action, ActedOnVersions, DocumentPermissionResolver,
};
use crate::execution::validation::state_transition::batch::transformer::v0::property_constraint_aggregates::VersionData;
use crate::platform_types::platform::PlatformStateRef;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::{DocumentTypeV0Getters, DocumentTypeV2Getters};
use dpp::data_contract::document_type::permissions::{
    AuthorizationRequest, DocumentAction, DocumentPermissions,
};
use dpp::data_contract::document_type::property_constraints::{
    data_with_stored_properties, DocumentSystemValues, StoredVersion,
};
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::data_contract::DataContract;
use dpp::document::{Document, DocumentV0Getters};
use dpp::platform_value::{Identifier, Value};
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;

/// Judges `action`, a transfer, a price update or a purchase by `actor_id` of `stored`, which
/// leaves `after`, by the `permissions` of `document_type` (of `contract`): `$owner` is the
/// stored owner; a condition reads the document as it will be, `$old.` the stored one, and
/// totals as they will be once the action is done; `$ownerId` is the owner the action leaves,
/// the recipient of a transfer and the buyer of a purchase. Every read is billed.
#[allow(clippy::too_many_arguments)]
pub(crate) fn judge_asset_action(
    permissions: &DocumentPermissions,
    contract: &DataContract,
    document_type: DocumentTypeRef<'_>,
    action: DocumentAction,
    actor_id: Identifier,
    stored: &Document,
    after: &Document,
    platform: &PlatformStateRef,
    block_info: &BlockInfo,
    execution_context: &mut StateTransitionExecutionContext,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    let after_data = Value::from(after.properties().clone());
    let stored_data = Value::from(stored.properties().clone());
    let data = data_with_stored_properties(after_data.clone(), stored_data.clone());
    let system = DocumentSystemValues {
        consensus: true,
        actor_id: Some(actor_id),
        stored: Some(StoredVersion::of_document(stored)),
        ..DocumentSystemValues::of_document(after)
    };
    let request = AuthorizationRequest {
        action,
        actor_id,
        owner_id: stored.owner_id(),
        creator_id: stored.creator_id(),
        contract_owner_id: contract.owner_id(),
        change_set: None,
        moderator_fields: document_type.moderator_changeable_fields(),
        acted_on: stored.properties(),
        data: &data,
        system: &system,
        stored: None,
        barred: false,
    };
    let versions = ActedOnVersions {
        written: Some(VersionData {
            id: after.id(),
            data: &after_data,
            owner_id: after.owner_id(),
        }),
        stored: Some(VersionData {
            id: stored.id(),
            data: &stored_data,
            owner_id: stored.owner_id(),
        }),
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
        stored.id(),
        document_type.name(),
        &request,
        None,
        &mut resolver,
        platform_version,
    )?;
    Ok(SimpleConsensusValidationResult::new_with_errors(
        decision.errors,
    ))
}
