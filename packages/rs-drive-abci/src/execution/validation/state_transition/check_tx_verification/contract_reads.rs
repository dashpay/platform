//! What it may cost to read other contracts, which a block bills by their size and `check_tx` does
//! not look at.

use crate::error::Error;
use dpp::block::epoch::Epoch;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::config::role::accessors::v0::ContractRoleV0Getters;
use dpp::data_contract::config::v3::DataContractConfigGettersV3;
use dpp::data_contract::document_type::accessors::DocumentTypeV1Getters;
use dpp::data_contract::document_type::class_methods::compile_role;
use dpp::data_contract::document_type::permissions::{DocumentTypePermissionsGetters, RoleTarget};
use dpp::data_contract::document_type::{
    DocumentPropertyReferenceTarget, DocumentTypeRef, PropertyReference,
};
use dpp::data_contract::DataContract;
use dpp::fee::Credits;
use dpp::moderation_charter::MODERATION_CHARTERS_CONTRACT_ID;
use dpp::platform_value::Identifier;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::BatchedTransitionAction;
use drive::state_transition_action::StateTransitionAction;
use std::collections::BTreeSet;

/// A bound on what a block may bill for reading contracts to judge the state of a transition. Each
/// counts as one of the largest size.
pub(super) fn contract_reads(
    action: &StateTransitionAction,
    drive: &Drive,
    epoch: &Epoch,
    platform_version: &PlatformVersion,
) -> Result<Credits, Error> {
    let count = match action {
        StateTransitionAction::DataContractCreateAction(create) => {
            read_by_contract(create.data_contract_ref(), platform_version)?
        }
        // Itself too, as it is stored, and once more for its moderators.
        StateTransitionAction::DataContractUpdateAction(update) => {
            read_by_contract(update.data_contract_ref(), platform_version)?.saturating_add(2)
        }
        StateTransitionAction::BatchAction(batch) => {
            let mut count: usize = 0;
            for member in batch.transitions() {
                if let BatchedTransitionAction::DocumentAction(document) = member {
                    let base = document.base();
                    let read = read_by_document_of(base.document_type()?, base.data_contract_id());
                    count = count.saturating_add(read);
                }
            }
            count
        }
        _ => 0,
    };
    if count == 0 {
        return Ok(0);
    }
    let cost = cost_of_a_contract(drive, epoch, platform_version)?;
    Ok(cost.saturating_mul(count as u64))
}

/// The most that it costs to read a contract, one that keeps its history.
pub(in crate::execution) fn cost_of_a_contract(
    drive: &Drive,
    epoch: &Epoch,
    platform_version: &PlatformVersion,
) -> Result<Credits, Error> {
    let cost = drive.estimated_contract_fetch_cost_for_check_tx(epoch, platform_version)?;
    Ok(cost.processing_fee)
}

fn read_by_contract(
    contract: &DataContract,
    platform_version: &PlatformVersion,
) -> Result<usize, Error> {
    // Each of these is read once, and the contracts of tokens once for each document type.
    let mut others = BTreeSet::new();
    let mut of_tokens: usize = 0;
    let mut compiled = BTreeSet::new();
    for document_type in contract.document_types().values() {
        let document_type = document_type.as_ref();
        others.extend(named_by_references(document_type));
        if let Some(permissions) = document_type.permissions() {
            compiled.extend(permissions.roles.keys().cloned());
            others.extend(permissions.roles.values().flat_map(named_by_role));
        }
        let tokens = document_type.all_external_token_costs_contract_tokens();
        of_tokens = of_tokens.saturating_add(tokens.len());
    }
    for (name, role) in contract.config().roles().into_iter().flatten() {
        if !compiled.contains(name) {
            let role = compile_role(role.declaration(), platform_version)?;
            others.extend(role.iter().flat_map(named_by_role));
        }
    }
    others.remove(&contract.id());
    Ok(others.len().saturating_add(of_tokens))
}

/// The contracts that the declarations of a document type name: its references, its roles and its
/// prices.
pub(in crate::execution) fn named_by_document_type(
    document_type: DocumentTypeRef<'_>,
) -> BTreeSet<Identifier> {
    let mut named = named_by_type(document_type);
    let tokens = document_type.all_external_token_costs_contract_tokens();
    named.extend(tokens.into_keys());
    named
}

/// The same for a deletion, which has nothing to do with what the document refers to.
pub(in crate::execution) fn named_by_deletion(
    document_type: DocumentTypeRef<'_>,
) -> BTreeSet<Identifier> {
    let mut named = named_by_roles(document_type);
    let tokens = document_type.all_external_token_costs_contract_tokens();
    named.extend(tokens.into_keys());
    named
}

/// How many look-ups it may take to tell which roles somebody has for a document of this type.
pub(in crate::execution) fn role_leaves(document_type: DocumentTypeRef<'_>) -> u64 {
    let permissions = document_type.permissions().into_iter();
    let roles = permissions.flat_map(|permissions| permissions.roles.values());
    roles
        .map(|role| role.leaves_with_paths().len() as u64)
        .sum()
}

fn named_by_type(document_type: DocumentTypeRef<'_>) -> BTreeSet<Identifier> {
    let mut named = named_by_roles(document_type);
    named.extend(named_by_references(document_type));
    named
}

fn named_by_roles(document_type: DocumentTypeRef<'_>) -> BTreeSet<Identifier> {
    let permissions = document_type.permissions().into_iter();
    let roles = permissions.flat_map(|permissions| permissions.roles.values());
    roles.flat_map(named_by_role).collect()
}

/// How many contracts a block reads for a document of a type in a contract.
fn read_by_document_of(document_type: DocumentTypeRef<'_>, contract: Identifier) -> usize {
    let mut others = named_by_type(document_type);
    others.remove(&contract);
    let tokens = document_type.all_external_token_costs_contract_tokens();
    // Whoever writes a document names the contracts that these refer to.
    let named: usize = document_type
        .reference_declarations()
        .map(|(_, reference)| named_by_value(&reference))
        .sum();
    // A change to a team of moderators reads the contract that they moderate.
    let of_a_team = contract == MODERATION_CHARTERS_CONTRACT_ID;
    others
        .len()
        .saturating_add(tokens.len())
        .saturating_add(named)
        .saturating_add(usize::from(of_a_team))
}

/// The contracts that the references of a document type name.
fn named_by_references(
    document_type: DocumentTypeRef<'_>,
) -> impl Iterator<Item = Identifier> + '_ {
    let targets = document_type.reference_declarations();
    let targets = targets.filter_map(|(_, reference)| reference.target());
    targets
        .flat_map(DocumentPropertyReferenceTarget::leaves)
        .filter_map(|leaf| match leaf.as_list_element_reference() {
            Some(list) => list.contract_id,
            None => leaf.as_any_document_reference()?.contract_id,
        })
}

/// The contracts that a role names.
pub(in crate::execution) fn named_by_role(role: &RoleTarget) -> Vec<Identifier> {
    let leaves = role.leaves_with_paths().into_iter();
    leaves.filter_map(|(_, leaf)| leaf.contract_id()).collect()
}

/// How many contracts the values of a reference can name themselves.
fn named_by_value(reference: &PropertyReference<'_>) -> usize {
    let leaves = reference
        .target()
        .map(DocumentPropertyReferenceTarget::leaves);
    let leaves = leaves.unwrap_or_default();
    let is_contract = |leaf: &&&DocumentPropertyReferenceTarget| {
        matches!(leaf, DocumentPropertyReferenceTarget::Contract { .. })
    };
    let contracts = leaves.iter().filter(is_contract).count();
    let values = reference.max_references() as usize / leaves.len().max(1);
    contracts.saturating_mul(values)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::data_contract::conversion::json::DataContractJsonConversionMethodsV0;
    use drive::state_transition_action::contract::data_contract_create::v0::DataContractCreateTransitionActionV0;
    use drive::state_transition_action::contract::data_contract_create::DataContractCreateTransitionAction;
    use drive::state_transition_action::contract::data_contract_update::v0::DataContractUpdateTransitionActionV0;
    use drive::state_transition_action::contract::data_contract_update::DataContractUpdateTransitionAction;
    use drive::util::test_helpers::setup::setup_drive;
    use serde_json::json;

    /// A block reads each contract that a new one names once, and those of its prices once for each
    /// document type.
    #[test]
    fn should_count_the_contracts_that_a_contract_names() {
        let version = PlatformVersion::latest();
        let id = |byte| Identifier::from([byte; 32]);
        let refers = |position: u32, target: serde_json::Value| {
            json!({
                "type": "array",
                "byteArray": true,
                "minItems": 32,
                "maxItems": 32,
                "contentMediaType": "application/x.dash.dpp.identifier",
                "position": position,
                "refersTo": target,
            })
        };
        let member_of = |byte| {
            json!({
                "type": "permanentDocument",
                "contractId": id(byte),
                "documentType": "member",
            })
        };
        let role_of = |byte| {
            json!({
                "$formatVersion": "0",
                "contractId": id(byte),
                "documentType": "member",
                "findBy": { "identityId": "$actorId" },
            })
        };
        let priced = |properties: serde_json::Value| {
            json!({
                "type": "object",
                "properties": properties,
                "tokenCost": {
                    "create": { "contractId": id(6), "tokenPosition": 0, "amount": 1, "effect": 0 },
                },
                "permissions": {
                    "editorsPost": { "roles": "@editor", "actions": ["create"], "fields": ["*"] },
                },
                "additionalProperties": false,
            })
        };
        let contract = json!({
            "$formatVersion": "1",
            "id": id(9),
            "ownerId": id(8),
            "version": 1,
            "config": { "$formatVersion": "3", "roles": { "member": role_of(4), "editor": role_of(5) } },
            "documentSchemas": {
                "note": priced(json!({
                    "one": refers(0, member_of(1)),
                    "same": refers(1, member_of(1)),
                    "own": refers(2, member_of(9)),
                    "either": refers(3, json!({ "anyOf": [member_of(2), member_of(3)] })),
                    "named": refers(4, json!({ "type": "contract" })),
                })),
                "other": priced(json!({ "again": refers(0, member_of(2)) })),
                "member": {
                    "type": "object",
                    "properties": { "name": { "type": "string", "maxLength": 9, "position": 0 } },
                    "additionalProperties": false,
                },
            },
        });
        let contract = DataContract::from_json(contract, false, version).unwrap();
        let create = DataContractCreateTransitionActionV0 {
            data_contract: contract.clone(),
            identity_nonce: 1,
            user_fee_increase: 0,
        };
        let update = DataContractUpdateTransitionActionV0 {
            data_contract: contract.clone(),
            identity_contract_nonce: 1,
            user_fee_increase: 0,
        };
        let create = DataContractCreateTransitionAction::V0(create);
        let update = DataContractUpdateTransitionAction::V0(update);
        let (drive, epoch) = (setup_drive(None), Epoch::default());
        let count = |action| {
            let reads = contract_reads(&action, &drive, &epoch, version).unwrap();
            reads / cost_of_a_contract(&drive, &epoch, version).unwrap()
        };
        assert_eq!(count(create.into()), 5 + 2);
        // A block reads what is stored of it too, twice when it names moderators.
        assert_eq!(count(update.into()), 5 + 2 + 2);

        let count = |name| {
            let document_type = contract.document_type_for_name(name).unwrap();
            read_by_document_of(document_type, contract.id())
        };
        // Another role is none of its business.
        assert_eq!(count("note"), 4 + 1 + 1);
        assert_eq!(count("other"), 2 + 1);
        assert_eq!(count("member"), 0);
        let of = |name| {
            let document_type = contract.document_type_for_name(name).unwrap();
            let named = named_by_document_type(document_type);
            (named, role_leaves(document_type))
        };
        let ids = |ids: &[u8]| ids.iter().map(|byte| id(*byte)).collect();
        assert_eq!(of("note"), (ids(&[1, 2, 3, 5, 6, 9]), 1));
        assert_eq!(of("other"), (ids(&[2, 5, 6]), 1));
        assert_eq!(of("member"), (ids(&[]), 0));
        let member = contract.document_type_for_name("member").unwrap();
        let of_a_team = read_by_document_of(member, MODERATION_CHARTERS_CONTRACT_ID);
        assert_eq!(of_a_team, 1);
    }
}
