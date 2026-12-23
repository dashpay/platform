use std::collections::{BTreeMap, BTreeSet};

use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::{
    DocumentPropertyReferenceTarget, DocumentReferenceKind, PropertyReference, ReferenceCombinator,
    ReferenceHolder,
};
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;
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

use crate::error::Error;
use crate::execution::types::check_tx_reservation::CheckTxReservation;
use crate::execution::types::execution_operation::ValidationOperation;

/// Prices the document reads that a create or replace may make from its submitted values.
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
    for transition in batch.transitions() {
        let (base, data, is_create) = match transition {
            BatchedTransitionAction::DocumentAction(DocumentTransitionAction::CreateAction(
                create,
            )) => (create.base(), create.data(), true),
            BatchedTransitionAction::DocumentAction(DocumentTransitionAction::ReplaceAction(
                replace,
            )) => (replace.base(), replace.data(), false),
            _ => continue,
        };
        let contract = &base.data_contract_fetch_info_ref().contract;
        let Ok(document_type) = contract.document_type_for_name(base.document_type_name()) else {
            continue;
        };
        // Block validation reuses by-id reads and foreign contracts within each write.
        let mut documents_by_id = BTreeSet::new();
        let mut foreign_contracts = BTreeSet::new();
        // The delete of a document this create consumes is priced once per consumed type.
        let mut consumed_delete_fees: BTreeMap<&str, Credits> = BTreeMap::new();
        for (holder, reference) in document_type.reference_declarations() {
            let (target, on_elements, reads_an_identifier) = match reference {
                PropertyReference::KeyId(_) => continue,
                PropertyReference::Value(target) => (target, false, true),
                PropertyReference::Elements { target, .. } => (target, true, true),
                PropertyReference::Revealed(target) => (target, false, false),
            };
            let values = checked_values(&holder, data, on_elements);
            if values == 0 {
                continue;
            }
            for (leaf, leaf_when_held) in leaves_as_the_write_holds(target) {
                let Some((declaration, lookup)) = leaf
                    .as_any_document_reference()
                    .and_then(|declaration| Some((declaration, declaration.lookup?)))
                else {
                    let Some((target_contract, target_type, list_id_path, may_read_removal)) =
                        resolve_by_id_target(leaf, data, contract.id())
                    else {
                        continue;
                    };
                    let ids = referenced_document_ids(
                        holder,
                        data,
                        on_elements,
                        list_id_path,
                        is_create.then_some(writer_id),
                    );
                    if ids.is_empty() {
                        continue;
                    }
                    foreign_contracts.insert(target_contract);
                    for id in ids {
                        if documents_by_id.insert((target_contract, target_type, id)) {
                            reservation.bounds.push(query_bound.clone());
                        }
                        // A replace that retained a moderated reference may fall back to the
                        // removal record after the read of the live document.
                        if !is_create && may_read_removal {
                            reservation.bounds.push(query_bound.clone());
                        }
                    }
                    continue;
                };
                // Check tx does not compare the replacement to the stored document. Every
                // submitted value can need rechecking, except lookups only checked on create.
                if !is_create && lookup.is_checked_on_create_only(document_type.documents_mutable())
                {
                    continue;
                }
                if let (false, Some(foreign_contract)) = (is_create, declaration.contract_id) {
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
                    reservation.extend(operations.clone());
                }
            }
        }
        foreign_contracts.remove(&contract.id());
        for _ in foreign_contracts {
            reservation.bounds.push(query_bound.clone());
        }
    }
    Ok(reservation)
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

/// The primary keys a leaf can read. A list membership reference reads the document named
/// by its agreement's `$id` property. For owner and creator references on a replace, that
/// identity comes from the stored document, so reserve one read without assuming its key.
fn referenced_document_ids(
    holder: ReferenceHolder<'_>,
    data: &BTreeMap<String, Value>,
    on_elements: bool,
    list_id_path: Option<&str>,
    creator_and_owner_on_create: Option<Identifier>,
) -> BTreeSet<Option<[u8; 32]>> {
    if let Some(path) = list_id_path {
        return data
            .get_optional_identifier_at_path(path)
            .ok()
            .flatten()
            .map(Some)
            .into_iter()
            .collect();
    }

    match holder {
        ReferenceHolder::Property(path) if on_elements => match data.get_optional_at_path(path) {
            Ok(Some(Value::Array(elements))) => elements
                .iter()
                .filter_map(|element| element.to_hash256().ok().map(Some))
                .collect(),
            _ => BTreeSet::new(),
        },
        ReferenceHolder::Property(path) => data
            .get_optional_identifier_at_path(path)
            .ok()
            .flatten()
            .map(Some)
            .into_iter()
            .collect(),
        ReferenceHolder::Owner | ReferenceHolder::Creator => {
            BTreeSet::from([creator_and_owner_on_create.map(|id| id.to_buffer())])
        }
    }
}

/// How many values a create's reference held by `holder` is checked for: one for the writer
/// (`ownerRefersTo`, `creatorRefersTo`), one for a set property, each distinct identifier of a
/// set typed array when the reference is on its `items` (a block reads each element as a
/// 32-byte identifier and skips one an earlier element repeats), and none for an unset
/// property.
fn checked_values(
    holder: &ReferenceHolder,
    data: &BTreeMap<String, Value>,
    on_elements: bool,
) -> usize {
    let ReferenceHolder::Property(path) = holder else {
        return 1;
    };
    match data.get_optional_at_path(path) {
        Ok(None) | Ok(Some(Value::Null)) | Err(_) => 0,
        Ok(Some(Value::Array(elements))) if on_elements => elements
            .iter()
            .filter_map(|element| element.to_hash256().ok())
            .collect::<BTreeSet<[u8; 32]>>()
            .len(),
        Ok(Some(_)) => usize::from(!on_elements),
    }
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
