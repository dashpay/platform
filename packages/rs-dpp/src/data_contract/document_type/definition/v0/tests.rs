use super::abilities::CanBeDeleted;
use super::property::{Literal, ValueType, ValueTypes};
use super::rule::{Expression, Rule};
use super::support::OneOrMany;
use crate::data_contract::document_type::definition::{DocumentTypeDefinition, SchemaDefinitions};
use crate::serialization::{PlatformDeserializableUntrusted, PlatformSerializable};
use platform_serialization::PLATFORM_BINCODE_CONFIG;
use platform_value::{platform_value, Value};
use platform_version::version::PlatformVersion;
use std::collections::BTreeMap;

/// A document schema that uses a keyword of every part of the grammar.
fn schema() -> Value {
    platform_value!({
        "type": "object",
        "description": "a note left on a post",
        "documentsMutable": true,
        "canBeDeleted": "onlyWhenConsumed",
        "transferable": 1,
        "indices": [
            {
                "name": "byPost",
                "properties": [{ "postId": "asc" }, { "$createdAt": "asc" }],
                "countable": "countableAllowingOffset",
                "rankedCountable": { "at": "postId" },
                "terminal": ["$ownerId"]
            },
            {
                "name": "byLabel",
                "properties": [{ "label": "asc" }],
                "unique": true,
                "contested": {
                    "fieldMatches": [{ "field": "label", "regexPattern": "^[a-z]{3,19}$" }],
                    "resolution": 0,
                    "description": "short labels are contested"
                }
            },
            {
                "name": "byHour",
                "properties": [{ "$createdAt": "asc" }],
                "timeRange": { "on": "$createdAt", "range": 86400000u64, "step": 3600000u64 }
            }
        ],
        "properties": {
            "postId": {
                "type": "array",
                "byteArray": true,
                "minItems": 32,
                "maxItems": 32,
                "contentMediaType": "application/x.dash.dpp.identifier",
                "position": 0,
                "refersTo": {
                    "type": "permanentDocument",
                    "documentType": "post",
                    "where": {
                        "$ownerId": "$ownerId",
                        "status": { "in": ["open", "pinned"] },
                        "score": { "greaterThan": { "const": 3 } }
                    }
                }
            },
            "label": {
                "type": "string",
                "minLength": 3,
                "maxLength": 63,
                "pattern": "^[a-z0-9-]+$",
                "position": 1,
                "description": "what the note is filed under"
            },
            "normalizedLabel": {
                "type": "string",
                "maxLength": 63,
                "position": 2,
                "generatedFrom": {
                    "function": "sys.stringTransformations.homographSafeASCII",
                    "params": ["label"]
                }
            },
            "weight": {
                "type": "integer",
                "minimum": -5,
                "maximum": 5,
                "position": 3
            },
            "kind": {
                "type": "string",
                "enum": ["plain", "reply", null],
                "maxLength": 5,
                "position": 4
            },
            "tags": {
                "type": "array",
                "items": { "type": "string", "maxLength": 20 },
                "maxItems": 4,
                "uniqueItems": true,
                "position": 5
            },
            "place": {
                "type": "object",
                "properties": {
                    "latitude": { "type": "number", "minimum": -90.0, "maximum": 90.0, "position": 0 },
                    "longitude": { "type": "number", "position": 1 }
                },
                "required": ["latitude"],
                "additionalProperties": false,
                "position": 6
            },
            "fixed": { "type": "boolean", "const": null, "position": 7 },
            "author": { "$ref": "#/$defs/author", "position": 8 }
        },
        "required": ["postId", "label", "$createdAt"],
        "transient": ["weight"],
        "immutable": ["postId", { "property": "label", "when": { "present": "kind" } }],
        "propertyConstraints": {
            "weightFitsKind": {
                "ifThen": [
                    { "equal": ["kind", { "const": "plain" }] },
                    { "lessThanOrEqual": [{ "abs": "weight" }, 3] }
                ]
            },
            "fewNotes": {
                "lessThan": [{ "countOf": ["note", { "postId": "postId" }] }, 100]
            }
        },
        "ownerRefersTo": { "type": "identity" },
        "moderatorAbilities": { "delete": true, "deleteWithin": 86400, "changeFields": ["kind"] },
        "tokenCost": { "create": { "tokenPosition": 0, "amount": 10 } },
        "additionalProperties": false
    })
}

fn definition() -> DocumentTypeDefinition {
    DocumentTypeDefinition::try_from_schema(&schema(), PlatformVersion::latest())
        .expect("expected the schema to read as a definition")
}

#[test]
fn should_read_each_keyword_into_its_typed_field() {
    let DocumentTypeDefinition::V0(definition) = definition();
    assert_eq!(definition.properties.len(), 9);
    assert_eq!(
        definition.can_be_deleted,
        Some(CanBeDeleted::Mode(
            super::abilities::DeletionMode::OnlyWhenConsumed
        ))
    );
    let label = definition.properties.get("label").expect("label");
    assert_eq!(label.value_type, Some(ValueTypes::One(ValueType::String)));
    assert_eq!(label.max_length, Some(63));
    assert_eq!(label.position, Some(1));
    // A `null` among the allowed values, and a `const` of `null`, are values, not absences
    let kind = definition.properties.get("kind").expect("kind");
    assert_eq!(
        kind.allowed_values
            .as_ref()
            .and_then(|values| values.last()),
        Some(&Literal::Null)
    );
    let fixed = definition.properties.get("fixed").expect("fixed");
    assert_eq!(fixed.constant, Some(Literal::Null));
    let indices = definition.indices.as_ref().expect("indices");
    assert_eq!(
        indices[0].terminal,
        Some(OneOrMany::Many(vec!["$ownerId".to_string()]))
    );
    let constraints = definition.property_constraints.as_ref().expect("rules");
    assert!(matches!(
        constraints.get("fewNotes"),
        Some(Rule::LessThan(
            Expression::Operation(_),
            Expression::Integer(_)
        ))
    ));
}

#[test]
fn should_write_back_the_schema_it_was_read_from() {
    let written = definition().to_schema().expect("expected it to write");
    let expected: Value = schema()
        .try_to_validating_json()
        .expect("expected the schema to convert")
        .into();
    // Keyword for keyword, in whatever order: the maps of names keep theirs
    assert_eq!(sorted_keywords(&written), sorted_keywords(&expected));
    // And what was written reads back as the same definition
    assert_eq!(
        DocumentTypeDefinition::try_from_schema(&written, PlatformVersion::latest())
            .expect("expected the written schema to read"),
        definition()
    );
}

/// `schema` as JSON text with the keys of every object sorted, to compare two schemas whatever
/// order their keywords are written in.
fn sorted_keywords(schema: &Value) -> String {
    fn sorted(value: serde_json::Value) -> serde_json::Value {
        match value {
            serde_json::Value::Object(map) => {
                let mut entries: Vec<_> = map.into_iter().collect();
                entries.sort_by(|a, b| a.0.cmp(&b.0));
                serde_json::Value::Object(
                    entries
                        .into_iter()
                        .map(|(key, value)| (key, sorted(value)))
                        .collect(),
                )
            }
            serde_json::Value::Array(items) => {
                serde_json::Value::Array(items.into_iter().map(sorted).collect())
            }
            value => value,
        }
    }
    sorted(schema.try_to_validating_json().expect("converts")).to_string()
}

#[test]
fn should_keep_the_order_of_every_map_of_names() {
    let written = definition().to_schema().expect("expected it to write");
    let names = |map: &Value| -> Vec<String> {
        map.as_map()
            .expect("a map")
            .iter()
            .map(|(name, _)| name.as_text().expect("a name").to_string())
            .collect()
    };
    let properties = written.get_value("properties").expect("properties");
    assert_eq!(
        names(properties),
        [
            "postId",
            "label",
            "normalizedLabel",
            "weight",
            "kind",
            "tags",
            "place",
            "fixed",
            "author"
        ]
    );
    let place = properties.get_value("place").expect("place");
    assert_eq!(
        names(place.get_value("properties").expect("members")),
        ["latitude", "longitude"]
    );
    assert_eq!(
        names(written.get_value("propertyConstraints").expect("rules")),
        ["weightFitsKind", "fewNotes"]
    );
}

#[test]
fn should_round_trip_through_its_bytes_smaller_than_its_schema() {
    let definition = definition();
    let bytes = definition
        .serialize_to_bytes()
        .expect("expected it to serialize");
    assert_eq!(
        DocumentTypeDefinition::deserialize_from_bytes_untrusted_exact(&bytes)
            .expect("expected it to deserialize"),
        definition
    );
    let schema_bytes = bincode::encode_to_vec(schema(), PLATFORM_BINCODE_CONFIG)
        .expect("expected the schema to encode");
    assert!(
        bytes.len() * 2 < schema_bytes.len(),
        "the definition takes {} bytes, its schema {}",
        bytes.len(),
        schema_bytes.len()
    );
}

#[test]
fn should_refuse_bytes_left_over_and_bytes_cut_short() {
    let mut bytes = definition().serialize_to_bytes().expect("serializes");
    bytes.push(0);
    assert!(DocumentTypeDefinition::deserialize_from_bytes_untrusted_exact(&bytes).is_err());
    bytes.truncate(bytes.len() - 2);
    assert!(DocumentTypeDefinition::deserialize_from_bytes_untrusted_exact(&bytes).is_err());
}

fn refusal(schema: Value) -> String {
    DocumentTypeDefinition::try_from_schema(&schema, PlatformVersion::latest())
        .expect_err("expected the schema to be refused")
        .to_string()
}

#[test]
fn should_refuse_a_keyword_the_grammar_does_not_have() {
    let error = refusal(platform_value!({
        "type": "object",
        "properties": { "a": { "type": "string", "maxLenght": 3, "position": 0 } },
        "additionalProperties": false
    }));
    assert!(error.contains("maxLenght"), "{error}");
    let error = refusal(platform_value!({
        "type": "object",
        "properties": {},
        "additionalProperties": false,
        "documentsMutible": true
    }));
    assert!(error.contains("documentsMutible"), "{error}");
}

#[test]
fn should_refuse_a_value_of_another_kind_than_its_keyword_takes() {
    for (keyword, value) in [
        ("maxLength", platform_value!("3")),
        ("maxLength", platform_value!(-3)),
        ("byteArray", platform_value!(false)),
        ("type", platform_value!("text")),
        ("format", platform_value!("uuid")),
        ("refersTo", platform_value!({ "type": "document" })),
        (
            "generatedFrom",
            platform_value!({ "function": "sys.hash.sha256d", "params": [] }),
        ),
    ] {
        let mut property = platform_value!({ "position": 0 });
        property
            .set_value(keyword, value.clone())
            .expect("expected the keyword to be set");
        let error = refusal(platform_value!({
            "type": "object",
            "properties": { "a": property },
            "additionalProperties": false
        }));
        assert!(
            error.contains("does not read as a typed definition"),
            "{keyword}: {value}: {error}"
        );
    }
}

#[test]
fn should_refuse_a_key_named_twice_in_one_object() {
    let twice = Value::Map(vec![
        (
            Value::Text("type".to_string()),
            Value::Text("string".to_string()),
        ),
        (Value::Text("maxLength".to_string()), Value::U64(3)),
        (Value::Text("maxLength".to_string()), Value::U64(5)),
        (Value::Text("position".to_string()), Value::U64(0)),
    ]);
    let error = refusal(platform_value!({
        "type": "object",
        "properties": { "a": twice },
        "additionalProperties": false
    }));
    assert!(error.contains("`maxLength` more than once"), "{error}");
}

#[test]
fn should_refuse_a_rule_that_is_not_one_condition() {
    for rule in [
        platform_value!({ "equal": ["a", "b"], "present": "a" }),
        platform_value!({ "equal": ["a"] }),
        platform_value!({ "equals": ["a", "b"] }),
        platform_value!({ "lessThan": ["a", 1.5] }),
    ] {
        let error = refusal(platform_value!({
            "type": "object",
            "properties": { "a": { "type": "integer", "position": 0 } },
            "propertyConstraints": { "rule": rule.clone() },
            "additionalProperties": false
        }));
        assert!(
            error.contains("does not read as a typed definition"),
            "{rule}: {error}"
        );
    }
}

#[test]
fn should_write_out_the_property_type_shorthands() {
    let DocumentTypeDefinition::V0(definition) = DocumentTypeDefinition::try_from_schema(
        &platform_value!({
            "type": "object",
            "properties": { "who": { "type": "identifier", "position": 0 } },
            "additionalProperties": false
        }),
        PlatformVersion::latest(),
    )
    .expect("expected the shorthand to read");
    let who = definition.properties.get("who").expect("who");
    assert_eq!(who.value_type, Some(ValueTypes::One(ValueType::Array)));
    assert_eq!((who.min_items, who.max_items), (Some(32), Some(32)));
    assert_eq!(
        who.content_media_type.as_deref(),
        Some("application/x.dash.dpp.identifier")
    );
}

/// The document type parser reads an integer keyword from an integer alone, so a schema that
/// writes one with a fraction, even of zero, registers no document type where the parser reads
/// it. The definition takes none anywhere.
#[test]
fn should_refuse_an_integer_keyword_written_with_a_fraction() {
    for (max_length, position) in [
        (Value::Float(63.0), Value::U64(0)),
        (Value::Float(63.5), Value::U64(0)),
        (Value::I64(-1), Value::U64(0)),
        (Value::U64(63), Value::Float(0.0)),
        // Past what a position takes
        (Value::U64(63), Value::U64(u64::from(u32::MAX) + 1)),
    ] {
        let error = refusal(platform_value!({
            "type": "object",
            "properties": {
                "a": {
                    "type": "string",
                    "maxLength": max_length.clone(),
                    "position": position.clone()
                }
            },
            "additionalProperties": false
        }));
        assert!(
            error.contains("does not read as a typed definition"),
            "{max_length} {position}: {error}"
        );
    }
}

#[test]
fn should_read_and_write_the_definitions_of_a_contract() {
    let schema_defs: BTreeMap<String, Value> = [(
        "author".to_string(),
        platform_value!({
            "type": "object",
            "properties": {
                "name": { "type": "string", "maxLength": 40, "position": 0 }
            },
            "additionalProperties": false
        }),
    )]
    .into();
    let definitions =
        SchemaDefinitions::try_from_schema_defs(&schema_defs, PlatformVersion::latest())
            .expect("expected the definitions to read");
    let bytes = definitions.serialize_to_bytes().expect("serializes");
    assert_eq!(
        SchemaDefinitions::deserialize_from_bytes_untrusted_exact(&bytes).expect("deserializes"),
        definitions
    );
    let written = definitions.to_schema_defs().expect("writes");
    assert_eq!(
        SchemaDefinitions::try_from_schema_defs(&written, PlatformVersion::latest())
            .expect("expected the written definitions to read"),
        definitions
    );
}
