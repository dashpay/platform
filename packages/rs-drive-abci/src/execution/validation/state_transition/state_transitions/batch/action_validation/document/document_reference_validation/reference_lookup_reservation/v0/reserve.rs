use std::collections::{BTreeMap, BTreeSet};

use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::{DocumentTypeV0Getters, DocumentTypeV2Getters};
use dpp::data_contract::document_type::property_constraints::referenced_fields;
use dpp::data_contract::document_type::reference_lookup::owner_can_change;
use dpp::data_contract::document_type::{
    DocumentPropertyReferenceTarget, DocumentReferenceKind, KeyReferenceIdentityProperty,
    PropertyReference, ReferenceCombinator, ReferenceHolder,
};
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;
use dpp::identity::KeyID;
use dpp::platform_value::btreemap_extensions::BTreeValueMapPathHelper;
use dpp::platform_value::{Identifier, Value};
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_create_transition_action::DocumentCreateTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_replace_transition_action::DocumentReplaceTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::DocumentTransitionAction;
use drive::state_transition_action::batch::batched_transition::BatchedTransitionAction;
use drive::state_transition_action::StateTransitionAction;

use super::super::super::v2::{
    binds_a_changed_property, is_changed_field, kept_value_changed_fields,
};
use crate::error::Error;
use crate::execution::types::check_tx_reservation::CheckTxReservation;
use crate::execution::types::execution_operation::{RetrieveIdentityInfo, ValidationOperation};

/// Prices reference reads on creates and replaces from their submitted values.
/// Only check tx calls this generation. Blocks validate references and bill the reads directly.
pub(in super::super) fn reference_lookup_reservation_v0(
    action: &StateTransitionAction,
    drive: &Drive,
    block_info: &BlockInfo,
    platform_version: &PlatformVersion,
) -> Result<CheckTxReservation, Error> {
    let StateTransitionAction::BatchAction(batch) = action else {
        return Ok(CheckTxReservation::default());
    };
    let writer_id = batch.owner_id();
    let query_allowance = platform_version
        .fee_version
        .document_reference
        .lookup_query_credits_reserved;
    let query_bound = ValidationOperation::PrecalculatedOperation(
        FeeResult::new_from_processing_fee(query_allowance),
    );
    let mut reservation = CheckTxReservation::default();
    let mut contract_fetch_fee = None;
    for transition in batch.transitions() {
        let (base, data, replace) = match transition {
            BatchedTransitionAction::DocumentAction(DocumentTransitionAction::CreateAction(
                create,
            )) => (create.base(), create.data(), None),
            BatchedTransitionAction::DocumentAction(DocumentTransitionAction::ReplaceAction(
                replace,
            )) => (replace.base(), replace.data(), Some(replace)),
            _ => continue,
        };
        let contract = &base.data_contract_fetch_info_ref().contract;
        let Ok(document_type) = contract.document_type_for_name(base.document_type_name()) else {
            continue;
        };
        let is_create = replace.is_none();
        let owner_id = replace
            .and_then(|replace| replace.stored_owner_id())
            .unwrap_or(writer_id);
        let creator_id = match replace {
            Some(replace) => replace.creator_id(),
            None => Some(writer_id),
        };
        let changed_fields = replace.map(|replace| replace.changed_data_fields());
        let stored_values = replace.map(|replace| replace.stored_changed_values());
        let rules_read = replace.map(|_| referenced_fields(document_type.property_constraints()));
        let writer_can_change = owner_can_change(document_type);
        // Block validation reuses by-id reads and foreign contracts within each write.
        let mut documents_by_id = BTreeSet::new();
        let mut foreign_contracts = BTreeSet::new();
        let mut immutable_clear_contract_reads = 0;
        // Unlike the contract of a referenced document, a referenced contract is read again by
        // every value that names it, the declaring contract included.
        let mut referenced_contract_reads = 0;
        // The delete of a document this create consumes is priced once per consumed type.
        let mut consumed_delete_fees: BTreeMap<&str, Credits> = BTreeMap::new();
        for (holder, reference) in document_type.reference_declarations() {
            let (target, on_elements, reads_an_identifier) = match reference {
                PropertyReference::KeyId(reference) => {
                    if key_id_reference_reads_a_key(
                        holder.path(),
                        &reference.identity_property,
                        data,
                        creator_id,
                        changed_fields,
                    ) {
                        reservation
                            .billed
                            .push(ValidationOperation::RetrieveIdentity(
                                RetrieveIdentityInfo::one_key(),
                            ));
                    }
                    continue;
                }
                PropertyReference::Value(target) => (target, false, true),
                PropertyReference::Elements { target, .. } => (target, true, true),
                PropertyReference::Revealed(target) => (target, false, false),
            };
            // A sole identity target needs no read for the owner or creator.
            if !matches!(holder, ReferenceHolder::Property(_))
                && matches!(target, DocumentPropertyReferenceTarget::Identity)
            {
                continue;
            }
            let path = holder.path();
            // The immutable-field check reads the removed target before ordinary reference
            // validation, using a separate document and contract fetch.
            if let (
                Some(replace),
                ReferenceHolder::Property(path),
                DocumentPropertyReferenceTarget::DeletableDocument { contract_id, .. },
            ) = (replace, holder, target)
            {
                if !on_elements
                    && replace.removed_identifier_fields().contains_key(path)
                    && document_type.immutable_fields().contains(path)
                    && !document_type
                        .immutable_field_conditions()
                        .contains_key(path)
                {
                    reservation.bounds.push(query_bound.clone());
                    immutable_clear_contract_reads +=
                        usize::from(contract_id.is_some_and(|id| id != contract.id()));
                }
            }

            let bound_property_changed = changed_fields.is_some_and(|changed| {
                binds_a_changed_property(target, changed, writer_can_change)
            });
            if changed_fields.is_some_and(|changed| {
                !bound_property_changed
                    && !is_changed_field(changed, path)
                    && !rules_read
                        .as_ref()
                        .is_some_and(|fields| fields.contains_key(path))
            }) {
                continue;
            }

            let element_ids = on_elements.then(|| {
                let Ok(Some(Value::Array(elements))) = data.get_optional_at_path(path) else {
                    return BTreeSet::new();
                };
                let mut ids: BTreeSet<_> = elements
                    .iter()
                    .filter_map(|element| element.to_hash256().ok())
                    .collect();
                if !bound_property_changed {
                    if let Some(Ok(Some(Value::Array(stored_elements)))) =
                        stored_values.map(|stored| stored.get_optional_at_path(path))
                    {
                        for id in stored_elements
                            .iter()
                            .filter_map(|element| element.to_hash256().ok())
                        {
                            ids.remove(&id);
                        }
                    }
                }
                ids
            });
            let values = element_ids.as_ref().map_or_else(
                || usize::from(reference_value_is_set(holder, data)),
                BTreeSet::len,
            );
            if values == 0 {
                continue;
            }
            // A block decodes each identifier before reading the referenced entity.
            let identifiers = referenced_document_ids(
                holder,
                data,
                element_ids.as_ref(),
                None,
                owner_id,
                creator_id,
            )
            .len();
            for (leaf, leaf_when_held) in leaves_as_the_write_holds(target) {
                match leaf {
                    DocumentPropertyReferenceTarget::Identity => {
                        let reads = std::iter::repeat_n(
                            ValidationOperation::RetrieveIdentity(
                                RetrieveIdentityInfo::only_revision(),
                            ),
                            identifiers,
                        );
                        if leaf_when_held.checked {
                            reservation.billed.extend(reads);
                        } else {
                            reservation.bounds.extend(reads);
                        }
                        continue;
                    }
                    DocumentPropertyReferenceTarget::IdentityPublicKey {
                        key_id_property, ..
                    } => {
                        if holds_a_key_id(data, key_id_property) {
                            reservation.billed.extend(std::iter::repeat_n(
                                ValidationOperation::RetrieveIdentity(
                                    RetrieveIdentityInfo::one_key(),
                                ),
                                identifiers,
                            ));
                        }
                        continue;
                    }
                    DocumentPropertyReferenceTarget::Contract { .. } => {
                        referenced_contract_reads += identifiers;
                        continue;
                    }
                    DocumentPropertyReferenceTarget::Token => {
                        reservation
                            .bounds
                            .extend(std::iter::repeat_n(query_bound.clone(), identifiers));
                        continue;
                    }
                    DocumentPropertyReferenceTarget::PermanentDocument { .. }
                    | DocumentPropertyReferenceTarget::PermanentDocumentLookup { .. }
                    | DocumentPropertyReferenceTarget::DeletableDocument { .. }
                    | DocumentPropertyReferenceTarget::DeletableDocumentLookup { .. }
                    | DocumentPropertyReferenceTarget::ModeratedDocument { .. }
                    | DocumentPropertyReferenceTarget::ListElement(_)
                    | DocumentPropertyReferenceTarget::DynamicDocument(_)
                    | DocumentPropertyReferenceTarget::AnyOf(_)
                    | DocumentPropertyReferenceTarget::AllOf(_) => {}
                }
                let Some((declaration, lookup)) = leaf
                    .as_any_document_reference()
                    .and_then(|declaration| Some((declaration, declaration.lookup?)))
                else {
                    let Some((target_contract, target_type, list_id_path, may_read_removal)) =
                        resolve_by_id_target(leaf, data, contract.id())
                    else {
                        continue;
                    };
                    // The block resolves the foreign contract before reading a list
                    // reference's document ID, even if that ID is absent.
                    foreign_contracts.insert(target_contract);
                    let ids = referenced_document_ids(
                        holder,
                        data,
                        element_ids.as_ref(),
                        list_id_path,
                        owner_id,
                        creator_id,
                    );
                    for id in ids {
                        if documents_by_id.insert((target_contract, target_type, id)) {
                            reservation.bounds.push(query_bound.clone());
                        }
                        // A replace that retained a moderated reference may fall back to the
                        // removal record after the read of the live document.
                        if may_read_removal
                            && kept_value_changed_fields(changed_fields, stored_values, path, &id)
                                .is_some()
                        {
                            reservation.bounds.push(query_bound.clone());
                        }
                    }
                    continue;
                };
                // A replace can recheck ordinary lookups. A computed commitment key is
                // checked only on create.
                if !is_create && lookup.is_checked_on_create_only(document_type.documents_mutable())
                {
                    continue;
                }
                if let Some(foreign_contract) = declaration.contract_id {
                    foreign_contracts.insert(foreign_contract);
                }
                let mut operations = CheckTxReservation::default();
                // A key's `"."` reads the identifier the reference holds, any of which is as
                // long as the writer's id, or names the property carrying the reference
                let reference_id = reads_an_identifier.then_some(writer_id);
                // A key reading the actor reads the writer, who signs its create: only
                // `apply_property_reference` 2 (protocol version 16) parses such a key, so
                // handing it is inert for every earlier version this generation serves
                if let (None, Some((_, key))) = (&lookup.choose_first, lookup.hash_key()) {
                    if let Ok(preimage) = key.preimage(
                        document_type,
                        reference_id,
                        writer_id,
                        Some(writer_id),
                        data,
                    ) {
                        let hash = ValidationOperation::DoubleSha256(
                            key.function.block_count(preimage.len()),
                        );
                        if leaf_when_held.checked {
                            operations.billed.push(hash);
                        } else {
                            operations.bounds.push(hash);
                        }
                    }
                }
                operations.bounds.push(query_bound.clone());
                // Registration admits `consume` only beside a `findBy` into the declaring
                // contract
                if is_create && lookup.consume {
                    let delete_fee = match consumed_delete_fees.get(declaration.document_type_name)
                    {
                        Some(delete_fee) => Some(*delete_fee),
                        None => {
                            match contract.document_type_for_name(declaration.document_type_name) {
                                Ok(consumed_type) => {
                                    let delete_fee = drive
                                        .consumed_document_delete_cost(
                                            contract,
                                            consumed_type,
                                            block_info,
                                            platform_version,
                                        )
                                        .map_err(Error::Drive)?
                                        .processing_fee;
                                    consumed_delete_fees
                                        .insert(declaration.document_type_name, delete_fee);
                                    Some(delete_fee)
                                }
                                Err(_) => None,
                            }
                        }
                    };
                    if let Some(delete_fee) = delete_fee {
                        let delete = ValidationOperation::PrecalculatedOperation(
                            FeeResult::new_from_processing_fee(delete_fee),
                        );
                        // A block drops what an operand that fails consumes
                        if leaf_when_held.holds {
                            operations.billed.push(delete);
                        } else {
                            operations.bounds.push(delete);
                        }
                    }
                }
                for _ in 0..values {
                    reservation.billed.extend_from_slice(&operations.billed);
                    reservation.bounds.extend_from_slice(&operations.bounds);
                }
            }
        }
        foreign_contracts.remove(&contract.id());
        let contract_reads =
            foreign_contracts.len() + immutable_clear_contract_reads + referenced_contract_reads;
        if contract_reads > 0 {
            let fee = match contract_fetch_fee {
                Some(fee) => fee,
                None => {
                    let fee = drive
                        .estimated_contract_fetch_cost_for_check_tx(
                            &block_info.epoch,
                            platform_version,
                        )?
                        .processing_fee;
                    contract_fetch_fee = Some(fee);
                    fee
                }
            };
            let bound = ValidationOperation::PrecalculatedOperation(
                FeeResult::new_from_processing_fee(fee),
            );
            reservation
                .bounds
                .extend((0..contract_reads).map(|_| bound.clone()));
        }
    }
    Ok(reservation)
}

/// Whether the write holds a key id at `path`.
fn holds_a_key_id(data: &BTreeMap<String, Value>, path: &str) -> bool {
    matches!(
        data.get_optional_integer_at_path::<KeyID>(path),
        Ok(Some(_))
    )
}

/// A key read requires both the key id and the identity. Replaces check the owner's key
/// every time because ownership can change independently of the document properties.
/// Other keys are checked again only when the key id or its identity changes.
fn key_id_reference_reads_a_key(
    path: &str,
    identity_property: &KeyReferenceIdentityProperty,
    data: &BTreeMap<String, Value>,
    creator_id: Option<Identifier>,
    changed_fields: Option<&BTreeSet<String>>,
) -> bool {
    let changed = |path: &str| changed_fields.is_none_or(|changed| is_changed_field(changed, path));
    let checked = match identity_property {
        KeyReferenceIdentityProperty::OwnerId => true,
        KeyReferenceIdentityProperty::CreatorId => creator_id.is_some() && changed(path),
        KeyReferenceIdentityProperty::Property(identity_path) => {
            matches!(
                data.get_optional_identifier_at_path(identity_path),
                Ok(Some(_))
            ) && (changed(path) || changed(identity_path))
        }
    };
    checked && holds_a_key_id(data, path)
}

/// Resolves a by-id lookup's target from its declaration or the submitted document.
fn resolve_by_id_target<'a>(
    leaf: &'a DocumentPropertyReferenceTarget,
    data: &'a BTreeMap<String, Value>,
    declaring_contract: Identifier,
) -> Option<(Identifier, &'a str, Option<&'a str>, bool)> {
    if let Some(declaration) = leaf.as_any_document_reference() {
        return Some((
            declaration.contract_id.unwrap_or(declaring_contract),
            declaration.document_type_name,
            leaf.as_list_element_reference()
                .and_then(|list| list.document_id_property()),
            declaration.kind == DocumentReferenceKind::Moderated,
        ));
    }

    let dynamic = leaf.as_dynamic_document_reference()?;
    let target_contract = data
        .get(&dynamic.contract_id_property)?
        .to_identifier()
        .ok()?;
    let target_type = data.get(&dynamic.document_type_property)?.as_text()?;
    let may_read_removal = dynamic.kind.checked_as(DocumentReferenceKind::Moderated)
        == DocumentReferenceKind::Moderated;
    Some((target_contract, target_type, None, may_read_removal))
}

/// The identifiers a reference leaf can read. A list membership reference takes the document
/// id from its agreement's `$id` property. For a replace, the owner and creator are the identities
/// established by the transformer from the stored document.
fn referenced_document_ids(
    holder: ReferenceHolder<'_>,
    data: &BTreeMap<String, Value>,
    element_ids: Option<&BTreeSet<[u8; 32]>>,
    list_id_path: Option<&str>,
    owner_id: Identifier,
    creator_id: Option<Identifier>,
) -> Vec<[u8; 32]> {
    if let Some(path) = list_id_path {
        return data
            .get_optional_identifier_at_path(path)
            .ok()
            .flatten()
            .into_iter()
            .collect();
    }

    if let Some(element_ids) = element_ids {
        return element_ids.iter().copied().collect();
    }

    match holder {
        ReferenceHolder::Property(path) => data
            .get_optional_identifier_at_path(path)
            .ok()
            .flatten()
            .into_iter()
            .collect(),
        ReferenceHolder::Owner => vec![owner_id.to_buffer()],
        ReferenceHolder::Creator => creator_id.into_iter().map(|id| id.to_buffer()).collect(),
    }
}

fn reference_value_is_set(holder: ReferenceHolder<'_>, data: &BTreeMap<String, Value>) -> bool {
    let ReferenceHolder::Property(path) = holder else {
        return true;
    };
    matches!(data.get_optional_at_path(path), Ok(Some(value)) if !matches!(value, Value::Null))
}

/// What a block is sure of about a single target of a reference expression whenever it accepts
/// the write.
#[derive(Clone, Copy)]
struct LeafWhenHeld {
    /// The block checks it.
    checked: bool,
    /// It holds.
    holds: bool,
}

/// The single targets of `target` in declared order, each with what a block is sure of about it
/// whenever it accepts the write. An `allOf` that holds checks every operand, and each holds;
/// one that may not hold is sure to check its first operand alone, as it stops at the first
/// that fails. An `anyOf` checks its first operand whenever it is checked, and stops at the
/// first operand that holds, so no operand is sure to hold and a later one is checked only when
/// every earlier one fails.
fn leaves_as_the_write_holds(
    target: &DocumentPropertyReferenceTarget,
) -> Vec<(&DocumentPropertyReferenceTarget, LeafWhenHeld)> {
    fn walk<'a>(
        target: &'a DocumentPropertyReferenceTarget,
        when_held: LeafWhenHeld,
        leaves: &mut Vec<(&'a DocumentPropertyReferenceTarget, LeafWhenHeld)>,
    ) {
        match target.combinator() {
            None => leaves.push((target, when_held)),
            Some((combinator, operands)) => {
                for (index, operand) in operands.operands().iter().enumerate() {
                    let operand_when_held = match combinator {
                        ReferenceCombinator::AllOf => LeafWhenHeld {
                            checked: when_held.holds || (when_held.checked && index == 0),
                            holds: when_held.holds,
                        },
                        ReferenceCombinator::AnyOf => LeafWhenHeld {
                            checked: when_held.checked && index == 0,
                            holds: false,
                        },
                    };
                    walk(operand, operand_when_held, leaves);
                }
            }
        }
    }
    let mut leaves = Vec::new();
    walk(
        target,
        LeafWhenHeld {
            checked: true,
            holds: true,
        },
        &mut leaves,
    );
    leaves
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_reserve_a_creator_key_only_with_a_known_creator() {
        let data = BTreeMap::from([("keyId".to_owned(), Value::U32(0))]);
        let changed = BTreeSet::from(["keyId".to_owned()]);
        let reads_key = |creator| {
            key_id_reference_reads_a_key(
                "keyId",
                &KeyReferenceIdentityProperty::CreatorId,
                &data,
                creator,
                Some(&changed),
            )
        };
        assert!(!reads_key(None));
        assert!(reads_key(Some(Identifier::from([1; 32]))));
    }

    #[test]
    fn should_keep_distinct_owner_and_creator_keys_for_document_reads() {
        let data = BTreeMap::new();
        let owner = Identifier::from([1; 32]);
        let creator = Identifier::from([2; 32]);
        let owner_keys = referenced_document_ids(
            ReferenceHolder::Owner,
            &data,
            None,
            None,
            owner,
            Some(creator),
        );
        let creator_keys = referenced_document_ids(
            ReferenceHolder::Creator,
            &data,
            None,
            None,
            owner,
            Some(creator),
        );
        assert_eq!(owner_keys, [owner.to_buffer()]);
        assert_eq!(creator_keys, [creator.to_buffer()]);

        let shared_keys = referenced_document_ids(
            ReferenceHolder::Creator,
            &data,
            None,
            None,
            owner,
            Some(owner),
        );
        assert_eq!(owner_keys, shared_keys);
    }
}
