//! The transitions an `indexOnly` document type has no document for.

use crate::error::Error;
use crate::execution::validation::state_transition::state_transitions::batch::transformer::v0::BatchTransitionInternalTransformerV0;
use dpp::consensus::basic::document::InvalidDocumentTransitionActionError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV2Getters;
use dpp::data_contract::DataContract;
use dpp::prelude::Identifier;
use dpp::state_transition::batch_transition::batched_transition::document_transition::{
    DocumentTransition, DocumentTransitionV0Methods,
};
use dpp::state_transition::batch_transition::document_base_transition::v0::v0_methods::DocumentBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::validation::ConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::state_transition_action::batch::batched_transition::BatchedTransitionAction;

/// The refusal of a transition that acts on a stored document, on an `indexOnly` document type,
/// which keeps index entries and no documents. `None` for any other type, and for the
/// transitions such a type takes or that structure validation refuses.
pub(super) fn refuse_action_on_an_index_only_type(
    contract: &DataContract,
    transition: &DocumentTransition,
    owner_id: Identifier,
    platform_version: &PlatformVersion,
) -> Result<Option<ConsensusValidationResult<BatchedTransitionAction>>, Error> {
    let action = match transition {
        DocumentTransition::Replace(_) => "replaced",
        DocumentTransition::Transfer(_) => "transferred",
        DocumentTransition::UpdatePrice(_) => "repriced",
        DocumentTransition::Purchase(_) => "purchased",
        DocumentTransition::Create(_)
        | DocumentTransition::Delete(_)
        | DocumentTransition::IndexOnlyDelete(_)
        | DocumentTransition::Erase(_) => return Ok(None),
    };
    let base = transition.base();
    let document_type_name = base.document_type_name();
    if !contract
        .document_type_optional_for_name(document_type_name)
        .is_some_and(|document_type| document_type.index_only())
    {
        return Ok(None);
    }
    BatchTransition::failed_per_transition_action(
        base,
        owner_id,
        vec![InvalidDocumentTransitionActionError::new(format!(
            "documents of indexOnly type {document_type_name} can not be {action}: the type \
             keeps index entries, not documents"
        ))
        .into()],
        platform_version,
    )
    .map(Some)
}
