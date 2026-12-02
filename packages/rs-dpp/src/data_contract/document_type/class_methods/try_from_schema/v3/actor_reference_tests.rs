//! `$actorId`, the identity that signs the transition, in a reference
//! (`apply_property_reference` 2, selected only by the mock version exercising document
//! permissions): read wherever the shipped grammar reads the writer as `"$ownerId"` (a `findBy`
//! source, a param of a `findBy` or `validWhen` function, a `where` value, the bound of a
//! `notEqual` or a `contains`), held as the appended actor variants, and judged by every rule
//! the writer is judged by. Below version 2 it is no system property a reference reads.

use super::choose_first_tests::{contract_revealing, creator_lookup, function, name_function};
use super::commit_reveal_lookup_tests::{
    dpns_contract, dpns_contract_with, salt_reference, salt_reveal,
};
use super::reference_test_helpers::{contract_on, identifier, CONTRACT_ID};
use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
use crate::data_contract::document_type::permissions::ACTOR_ID;
use crate::data_contract::document_type::{
    DocumentPropertyReferenceTarget, DocumentPropertyType, LookupKeyParam, LookupKeySource,
    WhereCondition, WhereContainsBound, WhereNotEqualBound,
};
use crate::data_contract::DataContract;
use crate::ProtocolError;
use platform_value::string_encoding::Encoding;
use platform_value::Identifier;
use platform_version::version::mocks::v5_test::TEST_PLATFORM_V5;
use platform_version::version::PlatformVersion;
use serde_json::json;
use std::collections::BTreeMap;

/// Registers `contract` where `apply_property_reference` is 2.
fn registered_with_the_actor(contract: serde_json::Value) -> Result<DataContract, ProtocolError> {
    contract_on(contract, true, &TEST_PLATFORM_V5)
}

/// Refused with `fragment` where `apply_property_reference` is 2, under full validation and
/// as a stored contract is read alike.
fn refused_with_the_actor(contract: serde_json::Value, fragment: &str) {
    for full_validation in [true, false] {
        let error = contract_on(contract.clone(), full_validation, &TEST_PLATFORM_V5)
            .expect_err("expected the contract to be refused");
        assert!(
            error.to_string().contains(fragment),
            "full validation {full_validation}: expected {fragment:?} in: {error}"
        );
    }
}

/// Refused by every protocol version whose `apply_property_reference` is 0 (14) or 1 (15, and
/// 16 until the permission slots are switched on there): under full validation by the schema
/// check, at `$actorId`, and as a stored contract is read by the parser, with `fragment`.
fn refused_below_the_actor(contract: serde_json::Value, fragment: &str) {
    for (protocol_version, slot) in [(14, 0), (15, 1), (16, 1)] {
        let platform_version =
            PlatformVersion::get(protocol_version).expect("a known protocol version");
        assert_eq!(
            platform_version
                .dpp
                .contract_versions
                .document_type_versions
                .schema
                .apply_property_reference,
            Some(slot),
            "protocol version {protocol_version}"
        );
        for (full_validation, fragment) in [(true, ACTOR_ID), (false, fragment)] {
            let error = contract_on(contract.clone(), full_validation, platform_version)
                .expect_err("expected a shipped protocol version to refuse $actorId");
            assert!(
                error.to_string().contains(fragment),
                "protocol version {protocol_version}, full validation {full_validation}: \
                 expected {fragment:?} in: {error}"
            );
        }
    }
}

/// A permanent `member` type, and a `post` whose `memberId` refers to a member under
/// `where_value`.
fn member_contract(where_value: serde_json::Value) -> serde_json::Value {
    member_contract_referring(json!({
        "type": "permanentDocument",
        "documentType": "member",
        "where": where_value
    }))
}

/// A permanent `member` type, and a `post` whose `memberId` carries `refers_to`.
fn member_contract_referring(refers_to: serde_json::Value) -> serde_json::Value {
    let mut member_id = identifier(0);
    member_id["refersTo"] = refers_to;
    json!({
        "$formatVersion": "1",
        "id": Identifier::from(CONTRACT_ID).to_string(Encoding::Base58),
        "ownerId": Identifier::from([8; 32]).to_string(Encoding::Base58),
        "version": 1,
        "documentSchemas": {
            "member": {
                "type": "object",
                "canBeDeleted": false,
                "documentsMutable": false,
                "properties": {
                    "identityId": identifier(0),
                    "invitedBy": identifier(1),
                    "delegates": {
                        "type": "array",
                        "items": {
                            "type": "array",
                            "byteArray": true,
                            "minItems": 32,
                            "maxItems": 32,
                            "contentMediaType": "application/x.dash.dpp.identifier"
                        },
                        "maxItems": 4,
                        "position": 2
                    },
                    "rank": { "type": "integer", "minimum": 0, "maximum": 10, "position": 3 }
                },
                "required": ["identityId", "invitedBy"],
                "additionalProperties": false
            },
            "post": {
                "type": "object",
                "documentsMutable": false,
                "properties": { "memberId": member_id },
                "required": ["memberId"],
                "additionalProperties": false
            }
        }
    })
}

/// The `where` of the post's reference to a member.
fn member_where(
    contract: &DataContract,
) -> (BTreeMap<String, String>, BTreeMap<String, WhereCondition>) {
    let post = contract.document_type_for_name("post").expect("the post");
    let property = post
        .flattened_properties()
        .get("memberId")
        .expect("memberId");
    match &property.property_type {
        DocumentPropertyType::IdentifierWithReference(
            DocumentPropertyReferenceTarget::PermanentDocument {
                property_agreement,
                where_conditions,
                ..
            },
        ) => (property_agreement.clone(), where_conditions.clone()),
        other => panic!("expected a permanent document reference, got {other:?}"),
    }
}

/// The domain's reveal with the writer written as the actor: the actor's own preorder of the
/// name, chosen first among those to the same name.
fn actor_reveal() -> serde_json::Value {
    json!({
        "type": "deletableDocument",
        "documentType": "preorder",
        "findBy": { "$ownerId": ACTOR_ID, "nameHash": name_function() },
        "constraints": {
            "minimumAgeBlocks": 1,
            "chooseFirst": {
                "among": "nameHash",
                "validWhen": {
                    "ownerNameHash": function(json!([
                        ACTOR_ID,
                        "normalizedLabel",
                        { "const": "." },
                        "normalizedParentDomainName"
                    ]))
                },
                "by": ["$createdAtBlockHeight"]
            }
        }
    })
}

#[test]
fn should_read_the_actor_as_a_where_value_and_bound() {
    let contract = registered_with_the_actor(member_contract(json!({
        "identityId": ACTOR_ID,
        "invitedBy": { "notEqual": ACTOR_ID },
        "delegates": { "contains": ACTOR_ID }
    })))
    .expect("expected the actor's where to register");
    let (agreement, conditions) = member_where(&contract);
    assert_eq!(
        agreement,
        BTreeMap::from([(ACTOR_ID.to_string(), "identityId".to_string())])
    );
    assert_eq!(
        conditions.get("invitedBy"),
        Some(&WhereCondition::NotEqual(WhereNotEqualBound::Actor))
    );
    assert_eq!(
        conditions.get("delegates"),
        Some(&WhereCondition::Contains(WhereContainsBound::Actor))
    );
}

#[test]
fn should_read_the_actor_as_a_find_by_source_and_a_function_param() {
    let contract = registered_with_the_actor(contract_revealing(actor_reveal()))
        .expect("expected the actor's reveal to register");
    let lookup = creator_lookup(&contract);
    assert_eq!(lookup.keys.get("$ownerId"), Some(&LookupKeySource::ActorId));
    let choose_first = lookup.choose_first.expect("chooseFirst");
    assert_eq!(choose_first.valid_when.params[0], LookupKeyParam::Actor);
}

/// The rules on the writer hold for the actor: `consume` needs the found document to be the
/// writer's own, which the actor's equality on `$ownerId` says.
#[test]
fn should_admit_consuming_a_document_the_actor_owns() {
    let contract = registered_with_the_actor(dpns_contract(salt_reveal(
        json!({ "constraints": { "minimumAgeBlocks": 1 }, "consume": true }),
        json!({ "$ownerId": ACTOR_ID }),
    )))
    .expect("expected the actor's consuming reveal to register");
    let target = salt_reference(&contract);
    let Some(declaration) = target.as_any_document_reference() else {
        panic!("expected a document reference");
    };
    assert_eq!(
        declaration.property_agreement,
        &BTreeMap::from([(ACTOR_ID.to_string(), "$ownerId".to_string())])
    );
}

/// Protocol versions 14, 15 and 16, whose reference parse is generation 0 or 1, refuse
/// `$actorId` in every place generation 2 reads it, as a system property no reference reads.
#[test]
fn should_refuse_the_actor_below_apply_property_reference_2() {
    let not_a_writer = "must name a property of the referring document type or its $ownerId";
    for where_value in [
        json!({ "identityId": ACTOR_ID }),
        json!({ "invitedBy": { "notEqual": ACTOR_ID } }),
        json!({ "delegates": { "contains": ACTOR_ID } }),
    ] {
        refused_below_the_actor(member_contract(where_value), not_a_writer);
    }
    refused_below_the_actor(
        contract_revealing(actor_reveal()),
        "not system property \"$actorId\"",
    );
}

/// The actor and the writer of the shipped grammar are one identity: a `where` naming both as
/// equalities names it twice.
#[test]
fn should_refuse_a_where_naming_the_writer_both_as_owner_and_as_actor() {
    refused_with_the_actor(
        member_contract(json!({ "identityId": ACTOR_ID, "invitedBy": "$ownerId" })),
        "names the writer twice",
    );
}

/// The actor is one identifier: no list holds all of it, and no ordering compares it.
#[test]
fn should_refuse_the_actor_where_the_writer_is_no_bound() {
    refused_with_the_actor(
        member_contract(json!({ "delegates": { "containsAll": ACTOR_ID } })),
        "$actorId",
    );
    refused_with_the_actor(
        member_contract(json!({ "rank": { "greaterThan": ACTOR_ID } })),
        "$actorId",
    );
}

/// A writer gate beside a `findBy` function is judged on the create alone, and the writer of the
/// create is exempt from "fixed once written" by either name: a consuming reveal registers on a
/// type whose documents can be replaced with the gate written `$actorId`, as with `$ownerId`.
#[test]
fn should_exempt_the_actor_gate_beside_a_find_by_function_on_a_mutable_type() {
    let with_gate = |writer: &str| {
        dpns_contract_with(
            salt_reveal(
                json!({ "constraints": { "minimumAgeBlocks": 1 }, "consume": true }),
                json!({ "$ownerId": writer }),
            ),
            // Replaceable, the values the reveal hashes fixed once written
            json!({
                "documentsMutable": true,
                "immutable": ["normalizedLabel", "parentDomainName"]
            }),
            json!({}),
        )
    };
    registered_with_the_actor(with_gate("$ownerId")).expect("the shipped spelling registers");
    registered_with_the_actor(with_gate(ACTOR_ID)).expect("the actor's spelling registers alike");
}

/// Inside an expression each operand keeps the writer as written: one gated on `$ownerId` holds
/// the writer's slot, one gated on `$actorId` the actor's, at whatever depth it sits.
#[test]
fn should_read_the_actor_in_the_operand_that_names_it() {
    let member = |where_value: serde_json::Value| json!({ "type": "permanentDocument", "documentType": "member", "where": where_value });
    let contract = registered_with_the_actor(member_contract_referring(json!({
        "anyOf": [
            member(json!({ "identityId": "$ownerId" })),
            {
                "allOf": [
                    member(json!({ "invitedBy": ACTOR_ID })),
                    member(json!({ "delegates": { "contains": ACTOR_ID } }))
                ]
            }
        ]
    })))
    .expect("expected the expression to register");
    let post = contract.document_type_for_name("post").expect("the post");
    let property = post
        .flattened_properties()
        .get("memberId")
        .expect("memberId");
    let DocumentPropertyType::IdentifierWithReference(target) = &property.property_type else {
        panic!("a reference: {property:?}");
    };
    let leaves = target.leaves_with_paths();
    let agreement = |at: &str| {
        let (_, leaf) = leaves
            .iter()
            .find(|(path, _)| path == at)
            .unwrap_or_else(|| panic!("a leaf at {at}: {leaves:?}"));
        let declaration = leaf
            .as_any_document_reference()
            .expect("a document reference");
        (
            declaration.property_agreement.clone(),
            declaration.where_conditions.clone(),
        )
    };
    assert_eq!(
        agreement("anyOf[0]").0,
        BTreeMap::from([("$ownerId".to_string(), "identityId".to_string())])
    );
    assert_eq!(
        agreement("anyOf[1].allOf[0]").0,
        BTreeMap::from([(ACTOR_ID.to_string(), "invitedBy".to_string())])
    );
    assert_eq!(
        agreement("anyOf[1].allOf[1]").1.get("delegates"),
        Some(&WhereCondition::Contains(WhereContainsBound::Actor))
    );
}

/// Two equalities naming the actor name the writer twice, refused in the author's spelling.
#[test]
fn should_refuse_a_where_naming_the_actor_in_two_equalities() {
    refused_with_the_actor(
        member_contract(json!({ "identityId": ACTOR_ID, "invitedBy": ACTOR_ID })),
        "names the writer twice",
    );
}
