//! Index selection for document reference lookups.
use crate::error::Error;
use dpp::consensus::ConsensusError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::methods::read_data_at_path;
use dpp::data_contract::document_type::{
    DocumentPropertyReferenceTarget, DocumentTypeRef, PropertyReference, ReferenceCombinator, ReferenceHolder,
};
use dpp::data_contract::DataContract;
use dpp::errors::consensus::state::document::referenced_entity_not_found_error::ReferencedEntityNotFoundError;
use dpp::platform_value::btreemap_extensions::BTreeValueMapPathHelper;
use dpp::platform_value::{Identifier, Value};
use dpp::version::PlatformVersion;
use drive::drive::contract::DataContractFetchInfo;
use drive::drive::Drive;
use drive::error::query::QuerySyntaxError;
use drive::error::Error as DriveError;
use drive::query::{DriveDocumentQuery, WhereClause, WhereOperator};
use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_create_transition_action::DocumentCreateTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_replace_transition_action::DocumentReplaceTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::DocumentTransitionAction;
use drive::state_transition_action::batch::batched_transition::BatchedTransitionAction;
use drive::state_transition_action::StateTransitionAction;
use std::borrow::Cow;
use std::collections::btree_map::Entry;
use std::collections::BTreeMap;
use std::sync::Arc;

pub(super) fn no_matching_index(error: &DriveError) -> bool {
    matches!(
        error,
        DriveError::Query(
            QuerySyntaxError::WhereClauseOnNonIndexedProperty(_)
                | QuerySyntaxError::QueryTooFarFromIndex(_)
        )
    )
}

/// Check tx only. A usable index leaves existence to the block. For a foreign
/// lookup we need the other contract's schema once, but never read its documents.
pub(in crate::execution) fn check_reference_lookup_indexes(
    action: &StateTransitionAction,
    drive: &Drive,
    platform_version: &PlatformVersion,
) -> Result<Option<ConsensusError>, Error> {
    let StateTransitionAction::BatchAction(batch) = action else {
        return Ok(None);
    };
    let actor = batch.owner_id();
    let mut foreign = BTreeMap::new();
    for transition in batch.transitions() {
        let BatchedTransitionAction::DocumentAction(action) = transition else {
            continue;
        };
        let (data, owner, creator, replacing) = match action {
            DocumentTransitionAction::CreateAction(create) => {
                (create.data(), actor, Some(actor), false)
            }
            DocumentTransitionAction::ReplaceAction(replace) => (
                replace.data(),
                replace.stored_owner_id().unwrap_or(actor),
                replace.creator_id(),
                true,
            ),
            _ => continue,
        };
        let contract = &action.base().data_contract_fetch_info_ref().contract;
        let declaring = action.base().document_type()?;
        for (holder, reference) in declaring.reference_declarations() {
            let Some(target) = reference.target() else {
                continue;
            };
            let path = holder.path();
            let Some(value) = reference_value(holder, &reference, owner, creator, data) else {
                continue;
            };
            let reference_id = match value.as_ref() {
                Value::Identifier(id) => Some(Identifier::from(*id)),
                _ => None,
            };
            let refusal = lookup_refusal(target, &mut |leaf| {
                let Some(declaration) = leaf.as_any_document_reference() else {
                    return Ok(None);
                };
                let Some(lookup) = declaration.lookup else {
                    return Ok(None);
                };
                if replacing && lookup.is_checked_on_create_only(declaring.documents_mutable()) {
                    return Ok(None);
                }
                let Some(referenced) = referenced_contract(
                    contract,
                    declaration.contract_id,
                    &mut foreign,
                    drive,
                    platform_version,
                )?
                else {
                    return Ok(None);
                };
                let Some(document_type) =
                    referenced.document_type_optional_for_name(declaration.document_type_name)
                else {
                    return Ok(None);
                };
                let digest = lookup.hash_key().and_then(|(_, key)| {
                    key.key_value(declaring, reference_id, owner, Some(actor), data)
                        .ok()
                        .map(|(digest, _)| digest)
                });
                let Some(keys) = lookup.key_values(
                    &value,
                    data,
                    owner,
                    Some(actor),
                    digest.map(Value::Bytes32).as_ref(),
                )?
                else {
                    return Ok(None);
                };
                if has_matching_index(referenced, document_type, keys, platform_version)? {
                    return Ok(None);
                }
                let path = if matches!(reference, PropertyReference::Elements { .. }) {
                    format!("{path}[0]")
                } else {
                    path.to_string()
                };
                let id = reference_id
                    .or_else(|| digest.map(Identifier::from))
                    .unwrap_or_default();
                Ok(Some(
                    ReferencedEntityNotFoundError::new(id, leaf.clone(), path).into(),
                ))
            })?;
            if refusal.is_some() {
                return Ok(refusal);
            }
        }
    }
    Ok(None)
}

/// Index selection distinguishes empty values on sparse indexes. Every
/// identifier in a typed array is nonempty and fixed-width, so one suffices.
fn reference_value<'a>(
    holder: ReferenceHolder,
    reference: &PropertyReference,
    owner: Identifier,
    creator: Option<Identifier>,
    data: &'a BTreeMap<String, Value>,
) -> Option<Cow<'a, Value>> {
    let id = match (holder, reference) {
        (ReferenceHolder::Owner, _) => owner.to_buffer(),
        (ReferenceHolder::Creator, _) => creator?.to_buffer(),
        (ReferenceHolder::Property(path), PropertyReference::Revealed(_)) => {
            return read_data_at_path(data, path).ok()?.map(Cow::Borrowed);
        }
        (ReferenceHolder::Property(path), PropertyReference::Elements { .. }) => data
            .get_optional_at_path(path)
            .ok()??
            .as_array()?
            .first()?
            .to_hash256()
            .ok()?,
        (ReferenceHolder::Property(path), _) => {
            data.get_optional_identifier_at_path(path).ok()??
        }
    };
    Some(Cow::Owned(Value::Identifier(id)))
}

fn referenced_contract<'a>(
    contract: &'a DataContract,
    id: Option<Identifier>,
    foreign: &'a mut BTreeMap<Identifier, Option<Arc<DataContractFetchInfo>>>,
    drive: &Drive,
    platform_version: &PlatformVersion,
) -> Result<Option<&'a DataContract>, Error> {
    let Some(id) = id.filter(|id| *id != contract.id()) else {
        return Ok(Some(contract));
    };
    let info = match foreign.entry(id) {
        Entry::Occupied(entry) => entry.into_mut(),
        Entry::Vacant(entry) => entry.insert(drive.get_contract_with_fetch_info(
            id.to_buffer(),
            false,
            None,
            platform_version,
        )?),
    };
    Ok(info.as_ref().map(|info| &info.contract))
}

/// Use the equality clauses of `fetch_document_through_lookup`. Drive can
/// choose any matching index, including one other than the declared unique index.
fn has_matching_index(
    contract: &DataContract,
    document_type: DocumentTypeRef,
    keys: BTreeMap<String, Value>,
    platform_version: &PlatformVersion,
) -> Result<bool, Error> {
    let mut query = DriveDocumentQuery::any_item_query(contract, document_type);
    for (field, value) in keys {
        query.internal_clauses.equal_clauses.insert(
            field.clone(),
            WhereClause {
                field,
                operator: WhereOperator::Equal,
                value,
            },
        );
    }
    match query.find_best_index(platform_version) {
        Ok(_) => Ok(true),
        Err(error) if no_matching_index(&error) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// A leaf whose result depends on document state may hold. An anyOf can
/// therefore be refused only if every operand has an index miss.
fn lookup_refusal(
    target: &DocumentPropertyReferenceTarget,
    check: &mut impl FnMut(&DocumentPropertyReferenceTarget) -> Result<Option<ConsensusError>, Error>,
) -> Result<Option<ConsensusError>, Error> {
    let Some((combinator, operands)) = target.combinator() else {
        return check(target);
    };
    let mut refusal = None;
    for operand in operands.operands() {
        refusal = lookup_refusal(operand, check)?;
        if match combinator {
            ReferenceCombinator::AnyOf => refusal.is_none(),
            ReferenceCombinator::AllOf => refusal.is_some(),
        } {
            break;
        }
    }
    Ok(refusal)
}
