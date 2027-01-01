//! Generation 0 of the charge for matching a document's texts against patterns, which
//! protocol version 16 selects.

use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
use crate::data_contract::document_type::schema::validation_schema::native_validator_of;
use crate::data_contract::document_type::ContestedIndexFieldMatch;
use crate::data_contract::schema::DataContractSchemaMethodsV0;
use crate::data_contract::DataContract;
use crate::serialization::{
    PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted,
    PlatformSerializableWithPlatformVersion,
};
use crate::tests::fixtures::get_data_contract_fixture;
use platform_value::{platform_value, Value};
use platform_version::version::PlatformVersion;
use std::collections::BTreeMap;

/// 3 steps and a class: 100 + 3 * 8 + 8 credits for a byte of text.
const LOWERCASE: &str = "^[a-z]*$";
const LOWERCASE_BYTE: u64 = 132;

/// A contract whose document type `item` is `schema`, registered at `platform_version`.
fn contract_at(schema: Value, platform_version: &PlatformVersion) -> DataContract {
    let mut contract =
        get_data_contract_fixture(None, 0, platform_version.protocol_version).data_contract_owned();
    contract
        .set_document_schema("item", schema, true, &mut Vec::new(), platform_version)
        .expect("expected the document type to register");
    contract
}

fn contract(schema: Value) -> DataContract {
    contract_at(schema, PlatformVersion::latest())
}

/// `contract` as a node reads it from state: no pattern of it compiled yet.
fn read_from_state(contract: &DataContract, platform_version: &PlatformVersion) -> DataContract {
    let bytes = contract
        .serialize_to_bytes_with_platform_version(platform_version)
        .expect("expected the contract to serialize");
    DataContract::versioned_deserialize_trusted(&bytes, false, platform_version)
        .expect("expected the contract to read back")
}

fn properties(value: Value) -> BTreeMap<String, Value> {
    value
        .into_btree_string_map()
        .expect("expected a map of properties")
}

/// What a document of `contract`'s `item` type with these properties is charged.
fn fee(contract: &DataContract, document: Value, joins_contests: bool) -> u64 {
    contract
        .document_pattern_match_fee(
            "item",
            &properties(document),
            joins_contests,
            u64::MAX,
            PlatformVersion::latest(),
        )
        .expect("expected the charge to be counted")
}

fn texts_contract() -> DataContract {
    contract(platform_value!({
        "type": "object",
        "properties": {
            "name": { "type": "string", "pattern": LOWERCASE, "maxLength": 100, "position": 0 },
            "note": { "type": "string", "maxLength": 100, "position": 1 },
            "count": { "type": "integer", "minimum": 0, "position": 2 },
        },
        "additionalProperties": false,
    }))
}

#[test]
fn should_charge_a_text_for_its_bytes_and_the_end_at_the_price_of_its_pattern() {
    let contract = texts_contract();
    assert_eq!(
        fee(&contract, platform_value!({ "name": "abc" }), false),
        4 * LOWERCASE_BYTE
    );
    // Bytes, not characters
    assert_eq!(
        fee(&contract, platform_value!({ "name": "é" }), false),
        3 * LOWERCASE_BYTE
    );
    // The empty text is matched too
    assert_eq!(
        fee(&contract, platform_value!({ "name": "" }), false),
        LOWERCASE_BYTE
    );
}

/// The patterns and the charges of the table in `book/src/fees/overview.md` ("Matching a
/// document's texts against patterns"), and the pattern it says is refused, which
/// `book/src/contract-keywords/property-schemas.md` names too. A change here is one there.
#[test]
fn should_register_the_patterns_the_book_prices_at_the_charges_it_gives() {
    let schema = |pattern: &str| {
        platform_value!({
            "type": "object",
            "properties": {
                "text": { "type": "string", "pattern": pattern, "maxLength": 1000, "position": 0 },
            },
            "additionalProperties": false,
        })
    };
    let registers = |pattern: &str| {
        let schemas = BTreeMap::from([("item".to_string(), schema(pattern))]);
        DataContract::validate_schema_patterns(&schemas, None, PlatformVersion::latest())
            .expect("expected the patterns to be judged")
            .is_valid()
    };
    for (pattern, text_bytes, credits) in [
        ("^[a-zA-Z0-9][a-zA-Z0-9-]{0,61}[a-zA-Z0-9]$", 63, 70_912),
        ("^[a-z]*$", 1000, 132_132),
        ("^[a-z]{0,1000}$", 1000, 16_132_116),
    ] {
        assert!(registers(pattern), "{pattern}");
        let document = platform_value!({ "text": "a".repeat(text_bytes) });
        assert_eq!(
            fee(&contract(schema(pattern)), document, false),
            credits,
            "{pattern}"
        );
    }
    assert!(!registers("^[a-z]{0,2000}$"));
}

#[test]
fn should_charge_nothing_for_what_reaches_no_pattern() {
    let contract = texts_contract();
    let document = platform_value!({ "note": "any text at all", "count": 3u64 });
    assert_eq!(fee(&contract, document, false), 0);
    // A property the type does not declare, and a value that is no text
    let document = platform_value!({ "other": "abc", "name": 7u64 });
    assert_eq!(fee(&contract, document, false), 0);
    assert_eq!(fee(&contract, platform_value!({}), false), 0);
}

#[test]
fn should_charge_a_text_whether_or_not_it_matches() {
    let contract = texts_contract();
    assert_eq!(
        fee(&contract, platform_value!({ "name": "ABC" }), false),
        fee(&contract, platform_value!({ "name": "abc" }), false)
    );
}

#[test]
fn should_charge_the_texts_of_nested_objects_and_of_lists() {
    let contract = contract(platform_value!({
        "type": "object",
        "properties": {
            "meta": {
                "type": "object",
                "properties": {
                    "tag": {
                        "type": "string", "pattern": LOWERCASE, "maxLength": 100, "position": 0,
                    },
                },
                "additionalProperties": false,
                "position": 0,
            },
            "tags": {
                "type": "array",
                "items": { "type": "string", "pattern": LOWERCASE, "maxLength": 100 },
                "maxItems": 8,
                "position": 1,
            },
        },
        "additionalProperties": false,
    }));
    assert_eq!(
        fee(
            &contract,
            platform_value!({ "meta": { "tag": "ab" } }),
            false
        ),
        3 * LOWERCASE_BYTE
    );
    assert_eq!(
        fee(
            &contract,
            platform_value!({ "tags": ["a", "bcd", ""] }),
            false
        ),
        (2 + 4 + 1) * LOWERCASE_BYTE
    );
}

#[test]
fn should_charge_a_text_for_the_pattern_of_the_definition_its_property_names() {
    let platform_version = PlatformVersion::latest();
    let mut contract =
        get_data_contract_fixture(None, 0, platform_version.protocol_version).data_contract_owned();
    let schemas = BTreeMap::from([(
        "item".to_string(),
        platform_value!({
            "type": "object",
            "properties": {
                "name": { "$ref": "#/$defs/label", "position": 0 },
            },
            "additionalProperties": false,
        }),
    )]);
    let defs = BTreeMap::from([(
        "label".to_string(),
        platform_value!({ "type": "string", "pattern": LOWERCASE, "maxLength": 100 }),
    )]);
    contract
        .set_document_schemas(schemas, Some(defs), true, &mut Vec::new(), platform_version)
        .expect("expected the document type to register");
    assert_eq!(
        fee(&contract, platform_value!({ "name": "abc" }), false),
        4 * LOWERCASE_BYTE
    );
}

fn contested_contract(pattern: &str) -> DataContract {
    contract(platform_value!({
        "type": "object",
        "properties": {
            "label": { "type": "string", "minLength": 1, "maxLength": 63, "position": 0 },
        },
        "required": ["label"],
        "documentsMutable": false,
        "canBeDeleted": false,
        "indices": [{
            "name": "byLabel",
            "properties": [{ "label": "asc" }],
            "unique": true,
            "contested": {
                "fieldMatches": [{ "field": "label", "regexPattern": pattern }],
                "resolution": 0,
            },
        }],
        "additionalProperties": false,
    }))
}

#[test]
fn should_charge_a_create_for_the_pattern_of_a_contested_index() {
    let contract = contested_contract(LOWERCASE);
    let document = platform_value!({ "label": "abc" });
    assert_eq!(fee(&contract, document.clone(), true), 4 * LOWERCASE_BYTE);
    // No other write looks for a contest
    assert_eq!(fee(&contract, document, false), 0);
}

/// A contested index matches texts alone, so another value costs nothing.
#[test]
fn should_charge_nothing_for_a_contested_value_that_is_no_text() {
    let contract = contested_contract(LOWERCASE);
    assert_eq!(fee(&contract, platform_value!({ "label": 7u64 }), true), 0);
}

#[test]
fn should_stop_counting_contested_patterns_above_the_most_it_is_given() {
    let schema = platform_value!({
        "type": "object",
        "properties": {
            "label": { "type": "string", "minLength": 1, "maxLength": 63, "position": 0 },
            "parent": { "type": "string", "minLength": 1, "maxLength": 63, "position": 1 },
        },
        "required": ["label", "parent"],
        "documentsMutable": false,
        "canBeDeleted": false,
        "indices": [{
            "name": "byParentLabel",
            "properties": [{ "parent": "asc" }, { "label": "asc" }],
            "unique": true,
            "contested": {
                "fieldMatches": [
                    { "field": "label", "regexPattern": LOWERCASE },
                    { "field": "parent", "regexPattern": LOWERCASE },
                ],
                "resolution": 0,
            },
        }],
        "additionalProperties": false,
    });
    let contract = contract(schema);
    let document = properties(platform_value!({ "label": "abc", "parent": "abc" }));
    let count = |most| {
        contract
            .document_pattern_match_fee("item", &document, true, most, PlatformVersion::latest())
            .expect("expected the charge to be counted")
    };
    assert_eq!(count(u64::MAX), 2 * 4 * LOWERCASE_BYTE);
    // One text past the most, and not the other
    assert_eq!(count(LOWERCASE_BYTE), 4 * LOWERCASE_BYTE);
}

#[test]
fn should_stop_counting_above_the_most_it_is_given() {
    let contract = contract(platform_value!({
        "type": "object",
        "properties": {
            "tags": {
                "type": "array",
                "items": { "type": "string", "pattern": LOWERCASE, "maxLength": 100 },
                "maxItems": 1000,
                "position": 0,
            },
        },
        "additionalProperties": false,
    }));
    let tags = Value::Array(vec![Value::Text("abc".to_string()); 1000]);
    let document = properties(platform_value!({ "tags": tags }));
    let platform_version = PlatformVersion::latest();
    let whole = contract
        .document_pattern_match_fee("item", &document, false, u64::MAX, platform_version)
        .expect("expected the charge to be counted");
    assert_eq!(whole, 1000 * 4 * LOWERCASE_BYTE);
    let most = 10 * 4 * LOWERCASE_BYTE;
    let stopped = contract
        .document_pattern_match_fee("item", &document, false, most, platform_version)
        .expect("expected the charge to be counted");
    // One text past the most, and not the other 989
    assert_eq!(stopped, most + 4 * LOWERCASE_BYTE);
}

#[test]
fn should_charge_nothing_for_a_document_type_the_contract_does_not_have() {
    let contract = texts_contract();
    let fee = contract
        .document_pattern_match_fee(
            "other",
            &properties(platform_value!({ "name": "abc" })),
            true,
            u64::MAX,
            PlatformVersion::latest(),
        )
        .expect("expected the charge to be counted");
    assert_eq!(fee, 0);
}

#[test]
fn should_charge_nothing_before_protocol_version_16() {
    let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
    let contract = contract_at(
        platform_value!({
            "type": "object",
            "properties": {
                "name": {
                    "type": "string", "pattern": LOWERCASE, "maxLength": 100, "position": 0,
                },
            },
            "additionalProperties": false,
        }),
        platform_version,
    );
    let fee = contract
        .document_pattern_match_fee(
            "item",
            &properties(platform_value!({ "name": "abc" })),
            true,
            u64::MAX,
            platform_version,
        )
        .expect("expected the method to run");
    assert_eq!(fee, 0);
}

#[test]
fn should_count_the_charge_without_compiling_a_pattern() {
    let platform_version = PlatformVersion::latest();
    let contract = read_from_state(&texts_contract(), platform_version);
    assert!(fee(&contract, platform_value!({ "name": "abc" }), true) > 0);
    let document_type = contract
        .document_type_for_name("item")
        .expect("expected the document type");
    let validator = native_validator_of(
        document_type.json_schema_validator_ref(),
        document_type.declared_in(contract.contract_definitions()),
        platform_version,
    )
    .expect("expected the validator to be looked up")
    .expect("expected the type to have a validator");
    assert_eq!(validator.attempted_patterns(), 0);

    let contract = read_from_state(&contested_contract(LOWERCASE), platform_version);
    assert!(fee(&contract, platform_value!({ "label": "abc" }), true) > 0);
    let document_type = contract
        .document_type_for_name("item")
        .expect("expected the document type");
    let compiled = document_type
        .indexes()
        .values()
        .filter_map(|index| index.contested_index.as_ref())
        .flat_map(|contested| contested.field_matches.values())
        .any(|field_match| match field_match {
            ContestedIndexFieldMatch::Regex(regex) => regex.is_compiled(),
            ContestedIndexFieldMatch::PositiveIntegerMatch(_) => false,
        });
    assert!(!compiled);
}

/// A pattern only a protocol version without the pattern limits registers, which a contract
/// registered then still holds: each of its 50,000 copies counts, so a text of 100 bytes is
/// charged more than one transition may be, and nothing is matched against it.
#[test]
fn should_charge_a_pattern_registered_before_the_pattern_limits_by_its_copies() {
    let schema = platform_value!({
        "type": "object",
        "properties": {
            "name": {
                "type": "string",
                "pattern": "^(?:a?){50000}$",
                "maxLength": 50000,
                "position": 0,
            },
        },
        "additionalProperties": false,
    });
    let platform_version = PlatformVersion::latest();
    let registered_at = PlatformVersion::get(14).expect("expected protocol version 14");
    let schemas = BTreeMap::from([("item".to_string(), schema.clone())]);
    let refused = DataContract::validate_schema_patterns(&schemas, None, platform_version)
        .expect("expected the pattern rule to run");
    assert!(!refused.is_valid());

    let contract = read_from_state(&contract_at(schema, registered_at), registered_at);
    // `a`, `?`, the group and the repetition, 50,000 times, and the two anchors
    let byte = 100 + (4 * 50_000 + 2) * 8;
    assert_eq!(fee(&contract, platform_value!({ "name": "" }), false), byte);
    let limit = platform_version
        .system_limits
        .max_state_transition_pattern_match_fee
        .expect("expected the latest protocol version to limit the charge");
    assert!(
        fee(
            &contract,
            platform_value!({ "name": "a".repeat(100) }),
            false
        ) > limit
    );

    // The validator of a contract read from state has compiled none of its patterns
    let document_type = contract
        .document_type_for_name("item")
        .expect("expected the document type");
    let validator = native_validator_of(
        document_type.json_schema_validator_ref(),
        document_type.declared_in(contract.contract_definitions()),
        platform_version,
    )
    .expect("expected the validator to be looked up")
    .expect("expected the type to have a validator");
    assert_eq!(validator.attempted_patterns(), 0);
}
