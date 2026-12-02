//! A shared role of a contract, as its config keeps it (`config.roles`): what the role's leaves
//! find, and how, in the form the role grammar reads its declaration
//! ([`RoleTarget`]). Its JSON and platform value forms are the declaration a contract writes,
//! with the role's `$formatVersion` beside its own keys:
//!
//! ```json
//! "member": {
//!   "$formatVersion": "0",
//!   "type": "deletableDocument",
//!   "documentType": "member",
//!   "findBy": { "identityId": "." }
//! }
//! ```
//!
//! Reading one checks its shape only; registration judges it under the protocol version's
//! limits and against the document types naming it.

use crate::data_contract::config::role::accessors::v0::ContractRoleV0Getters;
use crate::data_contract::config::role::v0::ContractRoleV0;
use crate::data_contract::document_type::permissions::RoleTarget;
use crate::errors::ProtocolError;
#[cfg(feature = "json-conversion")]
use crate::serialization::JsonConvertible;
#[cfg(feature = "value-conversion")]
use crate::serialization::ValueConvertible;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use serde::{Deserialize, Serialize};

pub mod accessors;
pub mod v0;

/// A shared role of a contract, by format version.
#[cfg_attr(feature = "json-conversion", derive(JsonConvertible))]
#[cfg_attr(feature = "value-conversion", derive(ValueConvertible))]
#[derive(
    Serialize,
    Deserialize,
    Decode,
    Encode,
    PlatformSerialize,
    PlatformDeserializeTrusted,
    PlatformDeserializeUntrusted,
    Debug,
    Clone,
    PartialEq,
    Eq,
    DecodeUntrusted,
)]
#[platform_serialize(unversioned)]
#[serde(tag = "$formatVersion")]
pub enum ContractRole {
    #[serde(rename = "0")]
    V0(ContractRoleV0),
}

impl ContractRoleV0Getters for ContractRole {
    fn target(&self) -> &RoleTarget {
        match self {
            ContractRole::V0(v0) => v0.target(),
        }
    }
}

#[cfg(all(
    test,
    feature = "json-conversion",
    feature = "value-conversion",
    feature = "serde-conversion"
))]
mod json_convertible_tests {
    use super::*;
    use crate::data_contract::document_type::permissions::{
        RoleDocumentKind, RoleOperands, MAX_ROLE_EXPRESSION_DECODE_DEPTH,
    };
    use crate::data_contract::document_type::{
        DocumentPropertyReferenceTarget, LookupKeySource, WhereCondition, WhereLiteral,
        WhereNotEqualBound, WhereOrdering, WhereOrderingBound,
    };
    use crate::serialization::{
        PlatformDeserializableTrusted, PlatformDeserializableUntrusted, PlatformSerializable,
    };
    use platform_value::string_encoding::Encoding;
    use platform_value::{platform_value, Identifier, Value};
    use serde_json::json;
    use std::collections::BTreeMap;

    fn other_contract() -> Identifier {
        Identifier::new([0xc4; 32])
    }

    /// A non-default role: an `anyOf` of a member found by the actor with `where` conditions
    /// (an ordering by a constant, an `in` of small integers, a `notEqual` of the actor), a
    /// profile in another contract, and a by-id scope leaf whose `where` is a writer gate.
    fn fixture_json() -> serde_json::Value {
        json!({
            "$formatVersion": "0",
            "anyOf": [
                {
                    "type": "deletableDocument",
                    "documentType": "member",
                    "findBy": { "identityId": "." },
                    "where": {
                        "invitedBy": { "notEqual": "$actorId" },
                        "rank": { "greaterThanOrEqual": { "const": 3 } },
                        "tier": { "in": [1, 2, 3] }
                    }
                },
                {
                    "type": "deletableDocument",
                    "contractId": other_contract().to_string(Encoding::Base58),
                    "documentType": "profile",
                    "findBy": { "$ownerId": "." }
                },
                {
                    "type": "permanentDocument",
                    "documentType": "project",
                    "findBy": { "$id": "projectId" },
                    "where": { "$ownerId": "$actorId" }
                }
            ]
        })
    }

    fn fixture() -> ContractRole {
        ContractRole::from_json(fixture_json()).expect("the fixture reads")
    }

    /// The role read field by field: what a silent rename or drop would lose.
    fn assert_fixture_fields(role: &ContractRole) {
        let RoleTarget::AnyOf(operands) = role.target() else {
            panic!("the role is an anyOf: {role:?}");
        };
        let [member, profile, project] = operands.operands() else {
            panic!("the anyOf has three operands: {role:?}");
        };
        let RoleTarget::Lookup(DocumentPropertyReferenceTarget::DeletableDocumentLookup {
            contract_id,
            document_type_name,
            property_agreement,
            where_conditions,
            lookup,
        }) = member
        else {
            panic!("the first operand is a lookup: {member:?}");
        };
        assert_eq!(*contract_id, None);
        assert_eq!(document_type_name, "member");
        assert!(property_agreement.is_empty());
        assert_eq!(
            lookup.keys.get("identityId"),
            Some(&LookupKeySource::ReferenceValue)
        );
        assert_eq!(
            where_conditions.get("invitedBy"),
            Some(&WhereCondition::NotEqual(WhereNotEqualBound::Writer))
        );
        assert_eq!(
            where_conditions.get("rank"),
            Some(&WhereCondition::Ordering {
                ordering: WhereOrdering::GreaterThanOrEqual,
                bound: WhereOrderingBound::Constant(3),
            })
        );
        assert_eq!(
            where_conditions.get("tier"),
            Some(&WhereCondition::In(vec![
                WhereLiteral::Integer(1),
                WhereLiteral::Integer(2),
                WhereLiteral::Integer(3),
            ]))
        );
        let RoleTarget::Lookup(DocumentPropertyReferenceTarget::DeletableDocumentLookup {
            contract_id,
            document_type_name,
            lookup,
            ..
        }) = profile
        else {
            panic!("the second operand is a lookup: {profile:?}");
        };
        assert_eq!(*contract_id, Some(other_contract()));
        assert_eq!(document_type_name, "profile");
        assert_eq!(
            lookup.keys.get("$ownerId"),
            Some(&LookupKeySource::ReferenceValue)
        );
        let RoleTarget::ById(by_id) = project else {
            panic!("the third operand is found by id: {project:?}");
        };
        assert_eq!(by_id.kind, RoleDocumentKind::Permanent);
        assert_eq!(by_id.contract_id, None);
        assert_eq!(by_id.document_type_name, "project");
        assert_eq!(by_id.id_property, "projectId");
        // The actor sits in the writer's slot
        assert_eq!(
            by_id.property_agreement.get("$ownerId").map(String::as_str),
            Some("$ownerId")
        );
        assert!(by_id.where_conditions.is_empty());
    }

    #[test]
    fn should_round_trip_a_role_through_json_with_its_full_wire_shape() {
        let original = fixture();
        assert_fixture_fields(&original);
        let json = original.to_json().expect("to_json");
        assert_eq!(json, fixture_json());
        let recovered = ContractRole::from_json(json).expect("from_json");
        assert_eq!(recovered, original);
        assert_fixture_fields(&recovered);
    }

    #[test]
    fn should_round_trip_a_role_through_a_platform_value_with_its_full_wire_shape() {
        let original = fixture();
        let value = original.to_object().expect("to_object");
        // The tag first, then the declaration's keys in the order it writes them; the
        // identifier and the integers keep their types
        assert_eq!(
            value,
            platform_value!({
                "$formatVersion": "0",
                "anyOf": [
                    {
                        "type": "deletableDocument",
                        "documentType": "member",
                        "findBy": { "identityId": "." },
                        "where": {
                            "invitedBy": { "notEqual": "$actorId" },
                            "rank": { "greaterThanOrEqual": { "const": 3u64 } },
                            "tier": { "in": [1u64, 2u64, 3u64] }
                        }
                    },
                    {
                        "type": "deletableDocument",
                        "contractId": other_contract(),
                        "documentType": "profile",
                        "findBy": { "$ownerId": "." }
                    },
                    {
                        "type": "permanentDocument",
                        "documentType": "project",
                        "findBy": { "$id": "projectId" },
                        "where": { "$ownerId": "$actorId" }
                    }
                ]
            })
        );
        let recovered = ContractRole::from_object(value).expect("from_object");
        assert_eq!(recovered, original);
        assert_fixture_fields(&recovered);
    }

    /// An `allOf` of a list's element in another contract, its document found by the id the
    /// acted-on document holds and bounded by a `where`, and a member found by the actor.
    fn all_of_json() -> serde_json::Value {
        json!({
            "$formatVersion": "0",
            "allOf": [
                {
                    "type": "permanentDocument",
                    "contractId": other_contract().to_string(Encoding::Base58),
                    "documentType": "roster",
                    "findBy": { "$id": "rosterId" },
                    "inList": "members",
                    "where": { "open": { "const": true } }
                },
                {
                    "type": "deletableDocument",
                    "documentType": "member",
                    "findBy": { "identityId": "." }
                }
            ]
        })
    }

    #[test]
    fn should_round_trip_an_all_of_holding_an_in_list_leaf() {
        let original = ContractRole::from_json(all_of_json()).expect("the role reads");
        let RoleTarget::AllOf(operands) = original.target() else {
            panic!("the role is an allOf: {original:?}");
        };
        let [listed, member] = operands.operands() else {
            panic!("the allOf has two operands: {original:?}");
        };
        let RoleTarget::Lookup(DocumentPropertyReferenceTarget::ListElement(list)) = listed else {
            panic!("the first operand is a list's element: {listed:?}");
        };
        assert_eq!(list.contract_id, Some(other_contract()));
        assert_eq!(list.document_type_name, "roster");
        assert_eq!(list.in_list, "members");
        // The id of the list's document joins the equalities, as `{ property: "$id" }`
        assert_eq!(
            list.property_agreement,
            BTreeMap::from([("rosterId".to_string(), "$id".to_string())])
        );
        assert_eq!(
            list.where_conditions,
            BTreeMap::from([(
                "open".to_string(),
                WhereCondition::Constant(WhereLiteral::Boolean(true))
            )])
        );
        assert!(
            matches!(
                member,
                RoleTarget::Lookup(DocumentPropertyReferenceTarget::DeletableDocumentLookup {
                    document_type_name,
                    ..
                }) if document_type_name == "member"
            ),
            "{member:?}"
        );

        let json = original.to_json().expect("to_json");
        assert_eq!(json, all_of_json());
        assert_eq!(ContractRole::from_json(json).expect("from_json"), original);

        let value = original.to_object().expect("to_object");
        assert_eq!(
            value,
            platform_value!({
                "$formatVersion": "0",
                "allOf": [
                    {
                        "type": "permanentDocument",
                        "contractId": other_contract(),
                        "documentType": "roster",
                        "findBy": { "$id": "rosterId" },
                        "inList": "members",
                        "where": { "open": { "const": true } }
                    },
                    {
                        "type": "deletableDocument",
                        "documentType": "member",
                        "findBy": { "identityId": "." }
                    }
                ]
            })
        );
        assert_eq!(
            ContractRole::from_object(value).expect("from_object"),
            original
        );
    }

    #[test]
    fn should_round_trip_a_role_through_bytes() {
        let original = fixture();
        let bytes = original.serialize_to_bytes().expect("the role encodes");
        assert_eq!(
            ContractRole::deserialize_from_bytes_trusted(&bytes).expect("the role decodes"),
            original
        );
        assert_eq!(
            ContractRole::deserialize_from_bytes_untrusted(&bytes).expect("the role decodes"),
            original
        );
        // Format 0 alone is the role's bytes after the variant's
        let ContractRole::V0(v0) = &original;
        let v0_bytes = v0.serialize_to_bytes().expect("format 0 encodes");
        assert_eq!(v0_bytes, bytes[1..]);
        assert_eq!(
            &ContractRoleV0::deserialize_from_bytes_trusted(&v0_bytes).expect("format 0 decodes"),
            v0
        );
        assert_eq!(
            &ContractRoleV0::deserialize_from_bytes_untrusted(&v0_bytes).expect("format 0 decodes"),
            v0
        );
    }

    /// The encoding of one role, pinned: a deletable member found by the actor.
    #[test]
    fn should_encode_a_role_as_pinned() {
        let role = ContractRole::from_json(json!({
            "$formatVersion": "0",
            "type": "deletableDocument",
            "documentType": "member",
            "findBy": { "identityId": "." }
        }))
        .expect("the role reads");
        let bytes = role.serialize_to_bytes().expect("the role encodes");
        assert_eq!(hex::encode(&bytes), GOLDEN_MEMBER_ROLE);
        assert_eq!(
            ContractRole::deserialize_from_bytes_untrusted(&bytes).expect("the role decodes"),
            role
        );
    }

    /// Format 0 (`00`), a lookup leaf (`00`), a deletable lookup (`0a`) naming no contract
    /// (`00`) of the type `member`, no `where` (`00 00`), `findBy` one key `identityId` from the
    /// acting identity (`01 .. 00`), neither aged, consumed nor chosen first (`00 00 00`).
    const GOLDEN_MEMBER_ROLE: &str = "00000a00066d656d6265720000010a6964656e74697479496400000000";

    /// The order of a declaration's keys and the integer type of a value change nothing: the
    /// role read, and its bytes, are the same.
    #[test]
    fn should_read_a_role_alike_whatever_its_key_order_or_integer_type() {
        let written = |rank: Value, tier: Vec<Value>| {
            platform_value!({
                "where": {
                    "tier": { "in": tier },
                    "rank": { "greaterThanOrEqual": { "const": rank } },
                    "invitedBy": { "notEqual": "$actorId" }
                },
                "findBy": { "identityId": "." },
                "documentType": "member",
                "type": "deletableDocument",
                "$formatVersion": "0"
            })
        };
        let member = |role: &ContractRole| {
            let RoleTarget::AnyOf(operands) = role.target() else {
                panic!("the fixture is an anyOf");
            };
            operands.operands()[0].clone()
        };
        let expected = member(&fixture());
        for (rank, tier) in [
            (
                Value::I32(3),
                vec![Value::I8(1), Value::U16(2), Value::I64(3)],
            ),
            (
                Value::I16(3),
                vec![Value::U32(1), Value::U8(2), Value::I32(3)],
            ),
        ] {
            let role = ContractRole::from_object(written(rank, tier)).expect("the role reads");
            assert_eq!(role.target(), &expected);
            let expected_role = ContractRole::V0(ContractRoleV0 {
                target: expected.clone(),
            });
            assert_eq!(
                role.serialize_to_bytes().expect("the role encodes"),
                expected_role
                    .serialize_to_bytes()
                    .expect("the role encodes")
            );
        }
    }

    /// A member found by the actor, its rank ordered by `rank` and its tier one of `tiers`.
    fn member_bounded(rank: Value, tiers: Vec<Value>) -> Value {
        platform_value!({
            "$formatVersion": "0",
            "type": "deletableDocument",
            "documentType": "member",
            "findBy": { "identityId": "." },
            "where": {
                "rank": { "greaterThan": { "const": rank } },
                "tier": { "in": tiers }
            }
        })
    }

    /// The integers JSON writes, from `i64::MIN` to `u64::MAX`, a role takes, and writes back
    /// through JSON and a platform value alike.
    #[test]
    fn should_round_trip_a_role_bounded_by_the_widest_integers_json_writes() {
        let role = ContractRole::from_object(member_bounded(
            Value::I64(i64::MIN),
            vec![Value::U64(u64::MAX), Value::I64(i64::MIN), Value::U64(0)],
        ))
        .expect("the role reads");
        let json = role.to_json().expect("to_json");
        assert_eq!(
            json["where"]["rank"]["greaterThan"]["const"],
            json!(i64::MIN)
        );
        assert_eq!(json["where"]["tier"]["in"], json!([u64::MAX, i64::MIN, 0]));
        assert_eq!(ContractRole::from_json(json).expect("from_json"), role);
        let value = role.to_object().expect("to_object");
        assert_eq!(ContractRole::from_object(value).expect("from_object"), role);
    }

    /// A whole float past the integers JSON writes is refused as the role is read, as a float
    /// of magnitude 2^52 or more, which may not be the integer written; an integer past 64 bits
    /// is refused as one JSON cannot write (`role_declaration`'s tests, from a platform value's
    /// 128-bit integers): every role read writes back through JSON.
    #[test]
    fn should_refuse_a_role_bounded_by_an_integer_json_cannot_write() {
        for (rank, tiers, refused) in [
            (
                Value::Float(1e20),
                vec![Value::U64(1), Value::U64(2)],
                "100000000000000000000",
            ),
            (
                Value::U64(1),
                vec![Value::U64(1), Value::Float(-1e19)],
                "-10000000000000000000",
            ),
        ] {
            let read = ContractRole::from_object(member_bounded(rank, tiers));
            assert!(
                read.as_ref()
                    .is_err_and(|error| error.to_string().contains(&format!(
                        "{refused}, read as a float of magnitude 2^52 or more"
                    ))),
                "{read:?}"
            );
        }
        let json = json!({
            "$formatVersion": "0",
            "type": "deletableDocument",
            "documentType": "member",
            "findBy": { "identityId": "." },
            "where": { "rank": { "greaterThan": { "const": 18_446_744_073_709_551_616.0 } } }
        });
        let read = ContractRole::from_json(json);
        assert!(
            read.as_ref().is_err_and(|error| error
                .to_string()
                .contains("18446744073709552000, read as a float of magnitude 2^52 or more")),
            "{read:?}"
        );
    }

    /// A role written in JSON text whose `rank` is bounded by `constant`, spelled as written.
    fn rank_bounded_text(constant: &str) -> String {
        format!(
            r#"{{"$formatVersion":"0","type":"deletableDocument","documentType":"member","findBy":{{"identityId":"."}},"where":{{"rank":{{"greaterThan":{{"const":{constant}}}}},"tier":{{"in":[1,2]}}}}}}"#
        )
    }

    /// JSON reads an integer past 64 bits, or one written with an exponent, as a float, rounded:
    /// `i64::MIN - 1` becomes `i64::MIN`, `9007199254740993e0` becomes 2^53. A float of
    /// magnitude 2^52 or more may not be the integer written, so a role refuses one; the same
    /// integer written as one, within 64 bits, reads exactly.
    #[test]
    fn should_refuse_a_role_integer_json_read_as_a_rounded_float() {
        // From 2^53 on a float holds every other integer at most, so one that reads as exactly
        // 2^53 may have been written as 2^53 + 1; from 2^52 on, a parse a step off is another
        // whole number
        for written in [
            "-9223372036854775809",
            "18446744073709551617",
            "1e19",
            "9007199254740993e0",
            "-9007199254740993e0",
            "9007199254740992.0",
            // In [2^52, 2^53) a float's step is 1, and serde_json's default parse may be a step
            // off: this one reads as 9007199254740990
            "9007199254740991.0",
            "-9007199254740991.0",
            "4503599627370496.0",
        ] {
            let text = rank_bounded_text(written);
            let read = serde_json::from_str::<ContractRole>(&text);
            assert!(
                read.as_ref().is_err_and(|error| error
                    .to_string()
                    .contains("read as a float of magnitude 2^52 or more")),
                "{written}: {read:?}"
            );
            let json: serde_json::Value = serde_json::from_str(&text).expect("the text is JSON");
            let read = ContractRole::from_json(json);
            assert!(
                read.as_ref().is_err_and(|error| error
                    .to_string()
                    .contains("read as a float of magnitude 2^52 or more")),
                "{written}: {read:?}"
            );
        }
        for (written, exact) in [
            ("-9223372036854775808", i128::from(i64::MIN)),
            ("18446744073709551615", i128::from(u64::MAX)),
            ("9007199254740993", 9_007_199_254_740_993),
            ("-9007199254740993", -9_007_199_254_740_993),
            ("1e15", 1_000_000_000_000_000),
            ("12.0", 12),
        ] {
            let role = serde_json::from_str::<ContractRole>(&rank_bounded_text(written))
                .unwrap_or_else(|error| panic!("{written}: {error}"));
            let RoleTarget::Lookup(DocumentPropertyReferenceTarget::DeletableDocumentLookup {
                where_conditions,
                ..
            }) = role.target()
            else {
                panic!("the role is a lookup: {role:?}");
            };
            assert_eq!(
                where_conditions.get("rank"),
                Some(&WhereCondition::Ordering {
                    ordering: WhereOrdering::GreaterThan,
                    bound: WhereOrderingBound::Constant(exact),
                }),
                "{written}"
            );
            let json = role.to_json().expect("to_json");
            assert_eq!(ContractRole::from_json(json).expect("from_json"), role);
        }
    }

    /// A role read back must say which format it is in, and be in one this version knows.
    #[test]
    fn should_refuse_a_role_without_a_known_format_version() {
        let mut missing = fixture_json();
        missing
            .as_object_mut()
            .expect("the fixture is an object")
            .remove("$formatVersion");
        let mut unknown = fixture_json();
        unknown["$formatVersion"] = json!("1");
        for json in [missing, unknown] {
            assert!(ContractRole::from_json(json.clone()).is_err(), "{json}");
            let value = platform_value::to_value(&json).expect("the JSON converts");
            assert!(ContractRole::from_object(value).is_err(), "{json}");
        }
    }

    /// A role nested `levels` deep, in alternating `anyOf` and `allOf`.
    fn nested(levels: usize) -> RoleTarget {
        let leaf = fixture();
        let RoleTarget::AnyOf(operands) = leaf.target() else {
            panic!("the fixture is an anyOf");
        };
        let leaf = operands.operands()[0].clone();
        let mut role = leaf.clone();
        for level in 0..levels {
            let operands = RoleOperands::new(vec![role, leaf.clone()]);
            role = if level % 2 == 0 {
                RoleTarget::AnyOf(operands)
            } else {
                RoleTarget::AllOf(operands)
            };
        }
        role
    }

    /// Past [`MAX_ROLE_EXPRESSION_DECODE_DEPTH`] a role is refused whether it is decoded from
    /// bytes or read from JSON or a platform value; at the bound it is read.
    #[test]
    fn should_refuse_a_role_nested_past_the_decode_bound_however_it_is_read() {
        let at_bound = ContractRole::V0(ContractRoleV0 {
            target: nested(MAX_ROLE_EXPRESSION_DECODE_DEPTH),
        });
        let bytes = at_bound.serialize_to_bytes().expect("the role encodes");
        assert_eq!(
            ContractRole::deserialize_from_bytes_untrusted(&bytes).expect("the role decodes"),
            at_bound
        );
        let json = at_bound.to_json().expect("to_json");
        assert_eq!(ContractRole::from_json(json).expect("from_json"), at_bound);

        let past_bound = ContractRole::V0(ContractRoleV0 {
            target: nested(MAX_ROLE_EXPRESSION_DECODE_DEPTH + 1),
        });
        let bytes = past_bound.serialize_to_bytes().expect("the role encodes");
        assert!(ContractRole::deserialize_from_bytes_untrusted(&bytes).is_err());
        assert!(ContractRole::deserialize_from_bytes_trusted(&bytes).is_err());
        let refusal = format!(
            "nested {} deep, above the maximum of {MAX_ROLE_EXPRESSION_DECODE_DEPTH}",
            MAX_ROLE_EXPRESSION_DECODE_DEPTH + 1
        );
        let json = past_bound.to_json().expect("to_json writes any depth");
        let read = ContractRole::from_json(json);
        assert!(
            read.as_ref()
                .is_err_and(|error| error.to_string().contains(&refusal)),
            "{read:?}"
        );
        let value = past_bound.to_object().expect("to_object writes any depth");
        let read = ContractRole::from_object(value);
        assert!(
            read.as_ref()
                .is_err_and(|error| error.to_string().contains(&refusal)),
            "{read:?}"
        );
    }
}
