use crate::error::Error;
use dpp::consensus::state::document::document_action_not_permitted_error::{
    DocumentActionNotPermittedError, DocumentActionRefusal,
};
use dpp::consensus::ConsensusError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV2Getters;
use dpp::data_contract::document_type::permissions::{
    AuthorizationRequest, ChangeSet, DocumentAction, DocumentPermissions,
};
use dpp::data_contract::document_type::property_constraints::DocumentSystemValues;
use dpp::data_contract::DataContract;
use dpp::platform_value::{Identifier, Value};
use dpp::state_transition::batch_transition::document_base_transition::v0::v0_methods::DocumentBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
use dpp::version::PlatformVersion;
use std::collections::{BTreeMap, BTreeSet};

/// The read-free part of the permission decision on `action` by `actor_id`: the refusal no
/// rule of `permissions` could lift, whatever every role and `when` said. `owner_known` when
/// the stored owner is `owner_id` (a delete knows no stored document here).
#[allow(clippy::too_many_arguments)]
pub(crate) fn refusal_before_reads(
    permissions: &DocumentPermissions,
    contract: &DataContract,
    document_type_name: &str,
    action: DocumentAction,
    actor_id: Identifier,
    owner_id: Identifier,
    creator_id: Option<Identifier>,
    change_set: Option<&ChangeSet>,
    owner_known: bool,
    platform_version: &PlatformVersion,
) -> Result<Option<DocumentActionRefusal>, Error> {
    let no_moderator_fields = BTreeSet::new();
    let moderator_fields = contract
        .document_types()
        .get(document_type_name)
        .map(|document_type| document_type.moderator_changeable_fields())
        .unwrap_or(&no_moderator_fields);
    let acted_on = BTreeMap::new();
    let data = Value::Null;
    let system = DocumentSystemValues::default();
    let request = AuthorizationRequest {
        action,
        actor_id,
        owner_id,
        creator_id,
        contract_owner_id: contract.owner_id(),
        change_set,
        moderator_fields,
        acted_on: &acted_on,
        data: &data,
        system: &system,
        stored: None,
        barred: false,
    };
    Ok(permissions.refusal_before_reads(&request, owner_known, platform_version)?)
}

/// The refusal of `action` on the document of `base` by `actor_id`.
pub(crate) fn not_permitted(
    base: &DocumentBaseTransition,
    actor_id: Identifier,
    action: DocumentAction,
    reason: DocumentActionRefusal,
) -> ConsensusError {
    DocumentActionNotPermittedError::new(
        base.id(),
        base.document_type_name().clone(),
        action.wire_name().to_string(),
        actor_id,
        reason,
    )
    .into()
}
