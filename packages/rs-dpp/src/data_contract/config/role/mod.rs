//! A shared role of a contract, as its config keeps it (`config.roles`): its declaration as
//! written, in the typed definition's reference grammar
//! ([`Reference`](crate::data_contract::document_type::definition::v0::reference::Reference)).
//! Its JSON and platform value forms are the declaration a contract writes, with the role's
//! `$formatVersion` beside its own keys:
//!
//! ```json
//! "member": {
//!   "$formatVersion": "0",
//!   "documentType": "member",
//!   "findBy": { "identityId": "$actorId" }
//! }
//! ```
//!
//! Reading one checks the grammar's shape only, its nesting held to the definition's bound;
//! registration compiles it, judging it under the protocol version's limits and against the
//! document types naming it.

use crate::data_contract::config::role::accessors::v0::ContractRoleV0Getters;
use crate::data_contract::config::role::v0::ContractRoleV0;
use crate::data_contract::document_type::definition::v0::reference::Reference;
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
    fn declaration(&self) -> &Reference {
        match self {
            ContractRole::V0(v0) => v0.declaration(),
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
    use crate::data_contract::document_type::definition::v0::nested::MAX_DEFINITION_DEPTH;
    use crate::serialization::{PlatformDeserializableUntrusted, PlatformSerializable};
    use serde_json::json;

    /// A role whose leaf is `leaf`, as a config writes it.
    fn role_json(leaf: serde_json::Value) -> serde_json::Value {
        let mut role = leaf;
        role["$formatVersion"] = json!("0");
        role
    }

    /// A member found by the actor.
    fn member() -> serde_json::Value {
        json!({ "documentType": "member", "findBy": { "identityId": "$actorId" } })
    }

    /// The encoding of one role, pinned: a member found by the actor.
    #[test]
    fn should_encode_a_role_as_pinned() {
        let role = ContractRole::from_json(role_json(member())).expect("the role reads");
        let bytes = role.serialize_to_bytes().expect("the role encodes");
        assert_eq!(hex::encode(&bytes), GOLDEN_MEMBER_ROLE);
        assert_eq!(
            ContractRole::deserialize_from_bytes_untrusted(&bytes).expect("the role decodes"),
            role
        );
    }

    /// Format 0 (`00`); the reference grammar's mask of the keywords declared, `documentType`
    /// and `findBy` (bits 2 and 3, `0c`); the type `member`; `findBy`, one key `identityId` from
    /// `$actorId`, a name (`00`).
    const GOLDEN_MEMBER_ROLE: &str =
        "000c066d656d626572010a6964656e7469747949640008246163746f724964";

    /// A role is kept as written: the order of its keys is part of it, so the same keys in
    /// another order are another role, as a contract update compares them.
    #[test]
    fn should_keep_a_role_as_written() {
        let written = role_json(json!({
            "documentType": "membership",
            "findBy": { "teamId": "teamId", "memberId": "$actorId" }
        }));
        let reordered = role_json(json!({
            "documentType": "membership",
            "findBy": { "memberId": "$actorId", "teamId": "teamId" }
        }));
        let role = ContractRole::from_json(written.clone()).expect("the role reads");
        assert_eq!(role.to_json().expect("to_json"), written);
        assert_ne!(
            ContractRole::from_json(reordered).expect("the reordered role reads"),
            role
        );
    }

    /// A role is read as written: a `where` literal written as a float of magnitude 2^52 or
    /// more, which a float may not hold exactly (`9007199254740993e0` reads as
    /// `9007199254740992`), is refused at the import of a role as registration refuses it, in
    /// every form a role is read from text or a value, at any depth of an `anyOf` or `allOf`.
    /// The same integer written as one reads, and writes back, as written.
    #[test]
    fn should_refuse_a_role_literal_a_float_cannot_hold_exactly() {
        let written = |literal: &str, nested: bool| {
            let leaf = format!(
                r#"{{ "documentType": "member", "findBy": {{ "identityId": "$actorId" }},
                     "where": {{ "rank": {{ "const": {literal} }} }} }}"#
            );
            if nested {
                format!(r#"{{ "$formatVersion": "0", "anyOf": [{leaf}, {leaf}] }}"#)
            } else {
                let mut leaf = leaf;
                leaf.insert_str(1, r#" "$formatVersion": "0","#);
                leaf
            }
        };
        for nested in [false, true] {
            let float = written("9007199254740993e0", nested);
            assert!(
                serde_json::from_str::<ContractRole>(&float).is_err(),
                "{float}"
            );
            let json: serde_json::Value = serde_json::from_str(&float).expect("the text is JSON");
            assert!(ContractRole::from_json(json.clone()).is_err(), "{float}");
            let value = platform_value::to_value(&json).expect("the JSON converts");
            assert!(ContractRole::from_object(value).is_err(), "{float}");

            let exact = written("9007199254740993", nested);
            let role: ContractRole = serde_json::from_str(&exact).expect("the integer reads");
            let written_back = serde_json::to_string(&role).expect("the role writes");
            assert!(written_back.contains("9007199254740993"), "{written_back}");
        }
    }

    /// A role read back must say which format it is in, and be in one this version knows.
    #[test]
    fn should_refuse_a_role_without_a_known_format_version() {
        let missing = member();
        let mut unknown = role_json(member());
        unknown["$formatVersion"] = json!("1");
        for json in [missing, unknown] {
            assert!(ContractRole::from_json(json.clone()).is_err(), "{json}");
            let value = platform_value::to_value(&json).expect("the JSON converts");
            assert!(ContractRole::from_object(value).is_err(), "{json}");
        }
    }

    /// A role in another contract, its id written in base58 or as its 32 bytes.
    fn cross_contract(contract_id: serde_json::Value) -> serde_json::Value {
        role_json(json!({
            "contractId": contract_id,
            "documentType": "profile",
            "findBy": { "$ownerId": "$actorId" },
            "where": { "verified": { "const": true } }
        }))
    }

    /// The three forms a role travels in, JSON, a platform value and bytes, each read back as the
    /// role written, the other contract's id in the form it was written in, and every form
    /// compiled to the same lookup into that contract.
    #[test]
    fn should_round_trip_a_cross_contract_role_through_json_a_value_and_bytes() {
        use crate::data_contract::document_type::class_methods::compile_role;
        use crate::data_contract::document_type::permissions::RoleLeaf;
        use platform_value::string_encoding::Encoding;
        use platform_value::Identifier;
        use platform_version::version::mocks::v5_test::TEST_PLATFORM_V5;

        let other = Identifier::new([0xc4; 32]);
        for written in [
            cross_contract(json!(other.to_string(Encoding::Base58))),
            cross_contract(json!(other.to_buffer().to_vec())),
        ] {
            let role = ContractRole::from_json(written.clone()).expect("the role reads");
            // JSON
            assert_eq!(role.to_json().expect("to_json"), written);
            // A platform value
            let value = role.to_object().expect("to_object");
            assert_eq!(
                value
                    .try_to_validating_json()
                    .expect("the value writes as JSON"),
                written
            );
            assert_eq!(ContractRole::from_object(value).expect("from_object"), role);
            // Bytes
            let bytes = role.serialize_to_bytes().expect("the role encodes");
            assert_eq!(
                ContractRole::deserialize_from_bytes_untrusted(&bytes).expect("the role decodes"),
                role
            );
            // The other contract, whichever form its id is written in
            let compiled = compile_role(role.declaration(), &TEST_PLATFORM_V5)
                .expect("the table compiles roles")
                .expect("the role compiles");
            let leaves = compiled.leaves_with_paths();
            let [(_, leaf)] = leaves.as_slice() else {
                panic!("one leaf: {compiled:?}");
            };
            assert!(matches!(leaf, RoleLeaf::Lookup(_)), "{compiled:?}");
            assert_eq!(leaf.contract_id(), Some(other));
            assert_eq!(leaf.document_type_name(), "profile");
        }
    }

    /// A role is held to the depth the typed definition holds a reference to, however it is
    /// read: from JSON, a platform value and bytes alike, `anyOf` and `allOf` alternating.
    #[test]
    fn should_hold_a_role_to_the_definition_depth_however_it_is_read() {
        std::thread::Builder::new()
            .stack_size(32 * 1024 * 1024)
            .spawn(|| {
                let nested = |levels: usize| {
                    let mut role = member();
                    for level in 0..levels {
                        let combinator = if level % 2 == 0 { "anyOf" } else { "allOf" };
                        role = json!({ combinator: [role, member()] });
                    }
                    role_json(role)
                };
                let at_bound = ContractRole::from_json(nested(MAX_DEFINITION_DEPTH - 1))
                    .expect("a role at the bound reads");
                let bytes = at_bound.serialize_to_bytes().expect("the role encodes");
                assert_eq!(
                    ContractRole::deserialize_from_bytes_untrusted(&bytes)
                        .expect("the role decodes"),
                    at_bound
                );
                let past_bound = nested(MAX_DEFINITION_DEPTH + 1);
                assert!(ContractRole::from_json(past_bound.clone()).is_err());
                let value = platform_value::to_value(&past_bound).expect("the JSON converts");
                assert!(ContractRole::from_object(value).is_err());
            })
            .expect("expected a thread")
            .join()
            .expect("expected the thread to finish");
    }
}
