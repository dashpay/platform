use super::abilities::CanBeDeleted;
use super::nested::{Nested, MAX_DEFINITION_DEPTH};
use super::permissions::PermissionAction;
use super::property::Property;
use super::property::{Literal, ValueType, ValueTypes};
use super::rule::{Expression, Rule};
use super::support::OneOrMany;
use super::support::{Integer, OrderedMap};
use super::DocumentTypeDefinitionV0;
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
                "type": "i8",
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
    let written = definition()
        .to_schema(PlatformVersion::latest())
        .expect("expected it to write");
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
    let written = definition()
        .to_schema(PlatformVersion::latest())
        .expect("expected it to write");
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
            "properties": { "a": { "type": "i64", "position": 0 } },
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
    let written = definitions
        .to_schema_defs(PlatformVersion::latest())
        .expect("writes");
    assert_eq!(
        SchemaDefinitions::try_from_schema_defs(&written, PlatformVersion::latest())
            .expect("expected the written definitions to read"),
        definitions
    );
}

/// A document schema with one property, `a`, holding `keywords`.
fn with_property(keywords: Value) -> Value {
    platform_value!({
        "type": "object",
        "properties": { "a": keywords },
        "additionalProperties": false
    })
}

fn read(schema: &Value) -> DocumentTypeDefinitionV0 {
    let DocumentTypeDefinition::V0(definition) =
        DocumentTypeDefinition::try_from_schema(schema, PlatformVersion::latest())
            .expect("expected the schema to read as a definition");
    definition
}

/// Registration leaves a `contains` to the document validator, which reads its
/// `additionalProperties` as either boolean; an object of a document may only be closed, which
/// registration says, not the definition.
#[test]
fn should_keep_the_additional_properties_a_schema_declares() {
    let schema = with_property(platform_value!({
        "type": "array",
        "items": { "type": "string", "maxLength": 5 },
        "maxItems": 3,
        "contains": {
            "type": "object",
            "properties": { "b": { "type": "string" } },
            "additionalProperties": true
        },
        "position": 0
    }));
    let definition = read(&schema);
    let contains = definition
        .properties
        .get("a")
        .and_then(|a| a.contains.as_ref())
        .expect("contains");
    assert_eq!(contains.additional_properties, Some(true));
    assert_eq!(
        sorted_keywords(
            &DocumentTypeDefinition::V0(definition)
                .to_schema(PlatformVersion::latest())
                .expect("writes")
        ),
        sorted_keywords(&schema)
    );
    // The document type itself is closed
    let error = refusal(platform_value!({
        "type": "object",
        "properties": {},
        "additionalProperties": true
    }));
    assert!(error.contains("only takes `false`"), "{error}");
}

/// Read as the keyword left out, a `null` would be dropped from the schema written back; read
/// by position, a list would be written back as an object.
#[test]
fn should_refuse_a_null_keyword_and_a_list_in_place_of_an_object() {
    for keywords in [
        platform_value!({ "type": "string", "maxLength": null, "position": 0 }),
        platform_value!({ "type": "string", "description": null, "position": 0 }),
        platform_value!({ "type": "string", "enum": null, "position": 0 }),
        platform_value!({ "type": "string", "refersTo": ["identity"], "position": 0 }),
        platform_value!({
            "type": "string",
            "generatedFrom": ["sys.stringTransformations.lowercase", ["b"]],
            "position": 0
        }),
        platform_value!(["string", 0]),
    ] {
        let error = refusal(with_property(keywords.clone()));
        assert!(
            error.contains("does not read as a typed definition"),
            "{keywords}: {error}"
        );
    }
    for (keyword, value) in [
        ("documentsMutable", Value::Null),
        ("indices", Value::Null),
        ("private", platform_value!([128])),
        ("moderatorAbilities", platform_value!([true])),
        ("indices", platform_value!([["byA"]])),
    ] {
        let mut schema = with_property(platform_value!({ "type": "string", "position": 0 }));
        schema.set_value(keyword, value.clone()).expect("sets");
        let error = refusal(schema);
        assert!(
            error.contains("does not read as a typed definition"),
            "{keyword}: {value}: {error}"
        );
    }
}

/// An object keeps the positions its members were registered with, which may start anywhere:
/// registration reads them as 64-bit.
#[test]
fn should_keep_a_member_position_past_32_bits() {
    let position = u64::from(u32::MAX) + 1;
    let schema = with_property(platform_value!({
        "type": "object",
        "properties": { "b": { "type": "string", "position": position } },
        "additionalProperties": false,
        "position": 0
    }));
    let definition = read(&schema);
    let member = definition
        .properties
        .get("a")
        .and_then(|a| a.properties.as_ref())
        .and_then(|members| members.get("b"))
        .expect("b");
    assert_eq!(member.position, Some(position));
}

#[test]
fn should_refuse_an_index_property_in_descending_order() {
    let index = |order: &str| {
        let mut schema = with_property(platform_value!({
            "type": "string",
            "maxLength": 20,
            "position": 0
        }));
        schema
            .set_value(
                "indices",
                platform_value!([{ "name": "byA", "properties": [{ "a": order }] }]),
            )
            .expect("sets");
        schema
    };
    read(&index("asc"));
    let error = refusal(index("desc"));
    assert!(
        error.contains("does not read as a typed definition"),
        "{error}"
    );
}

/// A schema of objects nested `levels` deep, the innermost holding `innermost`.
fn nested_objects(levels: usize, innermost: Value) -> Value {
    let mut property = innermost;
    for _ in 0..levels {
        property = platform_value!({
            "type": "object",
            "properties": { "a": property },
            "additionalProperties": false,
            "position": 0
        });
    }
    with_property(property)
}

/// Runs `checks` on a thread with the stack of a node's workers (`drive-abci` and `rs-dapi` give
/// theirs 8 MiB): a test thread has 2 MiB, less than an unoptimized build nests this deep in.
/// The deepest schema registration admits reads, encodes, decodes and writes within 4 MiB
/// unoptimized, and within 1 MiB optimized.
fn on_a_large_stack(checks: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(checks)
        .expect("expected the thread to start")
        .join()
        .expect("expected the checks to pass");
}

/// The deepest objects a schema registers: the schema is one value, and each property sits two
/// values deeper than what holds it, under `properties` and then under its own name.
#[test]
fn should_hold_every_nesting_of_objects_a_schema_registers() {
    on_a_large_stack(|| {
        let platform_version = PlatformVersion::latest();
        let max_depth = usize::from(
            platform_version
                .dpp
                .contract_versions
                .document_type_versions
                .schema
                .max_depth,
        );
        let leaf = platform_value!({ "type": "string", "position": 0 });
        // The innermost property is `(max_depth - 1) / 2` properties down
        let levels = (max_depth - 1) / 2 - 1;
        let schema = nested_objects(levels, leaf.clone());
        assert_eq!(schema.first_depth_exceeding(max_depth), None);
        assert!(schema.first_depth_exceeding(max_depth - 2).is_some());

        let definition = DocumentTypeDefinition::try_from_schema(&schema, platform_version)
            .expect("expected the deepest schema to read");
        let bytes = definition
            .serialize_to_bytes()
            .expect("expected it to serialize");
        assert_eq!(
            DocumentTypeDefinition::deserialize_from_bytes_untrusted_exact(&bytes)
                .expect("expected it to deserialize"),
            definition
        );
        assert_eq!(
            sorted_keywords(
                &definition
                    .to_schema(PlatformVersion::latest())
                    .expect("expected it to write")
            ),
            sorted_keywords(&schema)
        );

        // One level deeper is past what registration admits, and is refused before anything
        // recurses into it
        let error = DocumentTypeDefinition::try_from_schema(
            &nested_objects(levels + 1, leaf),
            platform_version,
        )
        .expect_err("expected a deeper schema to be refused")
        .to_string();
        assert!(error.contains("past the maximum of 256"), "{error}");
    });
}

/// A value holds bytes as one value, where the JSON a definition is read from, and the schema
/// it is written as, hold a list of them, one level deeper. A schema at the depth limit as a
/// value and past it as JSON is refused when it is read: read, its definition would not write.
#[test]
fn should_hold_a_schema_to_the_depth_limit_as_the_json_it_is_read_from() {
    on_a_large_stack(|| {
        let platform_version = PlatformVersion::latest();
        let deepest = |allowed: Value| {
            nested_objects(
                125,
                platform_value!({
                    "type": "array",
                    "byteArray": true,
                    "enum": [allowed],
                    "position": 0
                }),
            )
        };
        // The innermost property is 253 values deep, its `enum` 254, and the member of it
        // two lists more: 256 values deep either way, so it reads, and writes back
        let of_lists = deepest(platform_value!([[1, 2]]));
        assert_eq!(of_lists.first_depth_exceeding(256), None);
        assert!(of_lists.first_depth_exceeding(255).is_some());
        let definition = DocumentTypeDefinition::try_from_schema(&of_lists, platform_version)
            .expect("expected the schema at the limit to read");
        definition
            .to_schema(platform_version)
            .expect("expected what was read to write");

        // The same with the innermost list held as bytes, which JSON writes as a list one
        // level deeper: 256 values deep as a value, 257 as JSON
        let of_bytes = deepest(Value::Array(vec![Value::Array(vec![Value::Bytes(vec![
            1, 2,
        ])])]));
        assert_eq!(of_bytes.first_depth_exceeding(256), None);
        let error = DocumentTypeDefinition::try_from_schema(&of_bytes, platform_version)
            .expect_err("expected the schema past the limit as JSON to be refused")
            .to_string();
        assert!(error.contains("past the maximum of 256"), "{error}");
    });
}

/// A literal nests one value a level, so a schema registration admits can hold one a
/// definition does not: it is refused when read, not written to bytes that do not decode.
#[test]
fn should_refuse_a_literal_nested_past_what_a_definition_holds() {
    on_a_large_stack(|| {
        let example = |depth: usize| {
            let mut literal = Value::U64(1);
            for _ in 0..depth {
                literal = Value::Array(vec![literal]);
            }
            with_property(platform_value!({
                "type": "string",
                "examples": literal,
                "position": 0
            }))
        };
        // `examples` is a list of literals, here of one: `depth - 1` lists around an integer,
        // each list holding the next a level deeper
        let deepest = MAX_DEFINITION_DEPTH + 1;
        let definition =
            DocumentTypeDefinition::try_from_schema(&example(deepest), PlatformVersion::latest())
                .expect("expected the deepest literal to read");
        let bytes = definition
            .serialize_to_bytes()
            .expect("expected it to serialize");
        assert_eq!(
            DocumentTypeDefinition::deserialize_from_bytes_untrusted_exact(&bytes)
                .expect("expected it to deserialize"),
            definition
        );
        let error = DocumentTypeDefinition::try_from_schema(
            &example(deepest + 1),
            PlatformVersion::latest(),
        )
        .expect_err("expected a deeper literal to be refused")
        .to_string();
        // A literal is one of several shapes, and reports only that none of them read
        assert!(
            error.contains("does not read as a typed definition"),
            "{error}"
        );
    });
}

/// A `contains` nests one value a level, as a literal does, so registration admits a chain of
/// them a definition does not hold.
#[test]
fn should_refuse_a_contains_nested_past_what_a_definition_holds() {
    on_a_large_stack(|| {
        let chain = |levels: usize| {
            let mut contains = platform_value!({ "type": "string" });
            for _ in 0..levels {
                contains = platform_value!({ "type": "array", "contains": contains });
            }
            with_property(platform_value!({
                "type": "array",
                "items": { "type": "string", "maxLength": 5 },
                "maxItems": 3,
                "contains": contains,
                "position": 0
            }))
        };
        // The property's own `contains` is one level; each array in it holds the next
        let deepest = MAX_DEFINITION_DEPTH - 1;
        let schema = chain(deepest);
        // Well within what registration admits
        assert_eq!(schema.first_depth_exceeding(200), None);
        let definition =
            DocumentTypeDefinition::try_from_schema(&schema, PlatformVersion::latest())
                .expect("expected the deepest chain to read");
        let bytes = definition
            .serialize_to_bytes()
            .expect("expected it to serialize");
        assert_eq!(
            DocumentTypeDefinition::deserialize_from_bytes_untrusted_exact(&bytes)
                .expect("expected it to deserialize"),
            definition
        );
        let error =
            DocumentTypeDefinition::try_from_schema(&chain(deepest + 1), PlatformVersion::latest())
                .expect_err("expected a deeper chain to be refused")
                .to_string();
        assert!(error.contains("nesting depth"), "{error}");
    });
}

#[test]
fn should_refuse_definitions_decoded_out_of_the_order_of_their_names() {
    let property = read(&with_property(
        platform_value!({ "type": "string", "position": 0 }),
    ))
    .properties
    .get("a")
    .expect("a")
    .clone();
    let bytes = |names: &[&str]| {
        let entries: Vec<(String, _)> = names
            .iter()
            .map(|name| (name.to_string(), property.clone()))
            .collect();
        // The variant of generation 0, then its entries
        let mut bytes = vec![0];
        bytes.extend(bincode::encode_to_vec(entries, PLATFORM_BINCODE_CONFIG).expect("encodes"));
        bytes
    };
    let SchemaDefinitions::V0(definitions) =
        SchemaDefinitions::deserialize_from_bytes_untrusted_exact(&bytes(&["a", "b"]))
            .expect("expected names in order to decode");
    assert_eq!(definitions.len(), 2);
    for names in [["b", "a"], ["a", "a"]] {
        let error = SchemaDefinitions::deserialize_from_bytes_untrusted_exact(&bytes(&names))
            .expect_err("expected the names to be refused");
        assert!(
            error.to_string().contains("out of order or twice"),
            "{names:?}: {error}"
        );
    }
}

/// A derived reader takes a name written as an object of one key, and would write it back as
/// the string.
#[test]
fn should_read_a_name_from_a_string_alone() {
    for keywords in [
        platform_value!({ "type": "string", "format": { "email": null }, "maxLength": 9, "position": 0 }),
        platform_value!({ "type": { "string": null }, "position": 0 }),
        platform_value!({ "type": [{ "string": null }], "position": 0 }),
        platform_value!({
            "type": "string",
            "generatedFrom": {
                "function": { "sys.stringTransformations.lowercase": null },
                "params": ["b"]
            },
            "position": 0
        }),
        platform_value!({
            "type": "array",
            "byteArray": true,
            "encryptedFor": {
                "recipient": "$ownerId",
                "recipientKey": "b",
                "senderKey": "c",
                "scheme": { "ecdh-secp256k1-aes256-cbc": null }
            },
            "position": 0
        }),
        platform_value!({ "type": "string", "refersTo": { "type": { "identity": null } }, "position": 0 }),
    ] {
        let error = refusal(with_property(keywords.clone()));
        assert!(
            error.contains("does not read as a typed definition"),
            "{keywords}: {error}"
        );
    }
    for (keyword, value) in [
        (
            "indices",
            platform_value!([{ "name": "byA", "properties": [{ "a": { "asc": null } }] }]),
        ),
        (
            "indices",
            platform_value!([{ "name": "byA", "countable": { "countable": null } }]),
        ),
        (
            "canBeDeleted",
            platform_value!({ "onlyWhenConsumed": null }),
        ),
    ] {
        let mut schema = with_property(platform_value!({ "type": "string", "position": 0 }));
        schema.set_value(keyword, value.clone()).expect("sets");
        let error = refusal(schema);
        assert!(
            error.contains("does not read as a typed definition"),
            "{keyword}: {value}: {error}"
        );
    }
}

/// The rule language and a `where` read an integer from a number with no fraction; the
/// definition keeps it as written.
#[test]
fn should_keep_a_whole_number_a_rule_writes_as_a_float() {
    let mut schema = with_property(platform_value!({
        "type": "array",
        "byteArray": true,
        "minItems": 32,
        "maxItems": 32,
        "contentMediaType": "application/x.dash.dpp.identifier",
        "refersTo": {
            "type": "permanentDocument",
            "documentType": "post",
            "where": { "score": { "greaterThan": { "const": 3.0 } }, "kind": { "in": [1.0, 2] } }
        },
        "position": 0
    }));
    schema
        .set_value(
            "propertyConstraints",
            platform_value!({
                "cheap": { "lessThan": ["price", 3.0] },
                "listed": { "in": ["price", [1.0, 2, -3.0]] },
                "marked": { "equal": [{ "byteAt": ["a", 0.0] }, { "ifAbsent": ["b", 7.0] }] },
                "few": { "lessThan": [{ "countOf": ["note", { "weight": 2.0 }] }, 100] }
            }),
        )
        .expect("sets");
    let definition = read(&schema);
    let rules = definition.property_constraints.as_ref().expect("rules");
    assert!(matches!(
        rules.get("cheap"),
        Some(Rule::LessThan(
            Expression::Property(_),
            Expression::Integer(Integer::Whole(_))
        ))
    ));
    assert_eq!(
        sorted_keywords(
            &DocumentTypeDefinition::V0(definition)
                .to_schema(PlatformVersion::latest())
                .expect("writes")
        ),
        sorted_keywords(&schema)
    );

    // A number with a fraction is no integer, there as elsewhere, and neither is a whole number
    // past the 128 bits a rule reads an integer in
    for operand in [3.5, 1e300] {
        let mut schema = with_property(platform_value!({ "type": "i64", "position": 0 }));
        schema
            .set_value(
                "propertyConstraints",
                platform_value!({ "cheap": { "lessThan": ["a", operand] } }),
            )
            .expect("sets");
        let error = refusal(schema);
        assert!(
            error.contains("does not read as a typed definition"),
            "{operand}: {error}"
        );
    }
}

/// `0.0` and `-0.0` are two numbers to a schema and to the bytes, so they are to a definition.
#[test]
fn should_tell_apart_definitions_whose_zeros_differ_in_sign() {
    let bound = |minimum: f64| {
        DocumentTypeDefinition::try_from_schema(
            &with_property(platform_value!({
                "type": "number",
                "minimum": Value::Float(minimum),
                "enum": [Value::Float(minimum)],
                "position": 0
            })),
            PlatformVersion::latest(),
        )
        .expect("reads")
    };
    assert_eq!(bound(0.0), bound(0.0));
    assert_ne!(bound(0.0), bound(-0.0));
    assert_ne!(
        bound(0.0).serialize_to_bytes().expect("serializes"),
        bound(-0.0).serialize_to_bytes().expect("serializes")
    );
}

/// The platform bincode configuration reads a small integer from one byte, and from a longer
/// form: bytes that are not what a definition is written as are refused.
#[test]
fn should_decode_only_the_bytes_a_definition_is_written_as() {
    let definition = DocumentTypeDefinition::try_from_schema(
        &with_property(platform_value!({ "type": "string", "position": 0 })),
        PlatformVersion::latest(),
    )
    .expect("reads");
    let bytes = definition.serialize_to_bytes().expect("serializes");
    // The generation, written in one byte
    assert_eq!(bytes[0], 0);
    assert_eq!(
        DocumentTypeDefinition::deserialize_from_bytes_untrusted_exact(&bytes).expect("decodes"),
        definition
    );
    // The same generation in the three-byte form of an integer
    let mut longer = vec![251, 0, 0];
    longer.extend_from_slice(&bytes[1..]);
    // The plain decoder reads the same definition from it
    let (plain, _) = bincode::borrow_decode_from_slice_untrusted::<DocumentTypeDefinition, _>(
        &longer,
        PLATFORM_BINCODE_CONFIG,
    )
    .expect("expected the longer form to decode plainly");
    assert_eq!(plain, definition);
    for decoded in [
        DocumentTypeDefinition::deserialize_from_bytes_untrusted_exact(&longer),
        DocumentTypeDefinition::deserialize_from_bytes_untrusted(&longer),
        DocumentTypeDefinition::deserialize_from_bytes_untrusted_no_limit(&longer),
    ] {
        let error = decoded.expect_err("expected the longer form to be refused");
        assert!(
            error.to_string().contains("not the ones it is written as"),
            "{error}"
        );
    }
}

/// A definition built in Rust can nest within its own bound and write a schema deeper than
/// registration admits, which would not read back: it is refused when written.
#[test]
fn should_refuse_to_write_a_schema_nested_deeper_than_one_reads() {
    on_a_large_stack(|| {
        let platform_version = PlatformVersion::latest();
        let leaf: Property = serde_json::from_value(serde_json::json!({ "type": "string" }))
            .expect("expected the leaf to read");
        let nested = |levels: usize| {
            let mut property = leaf.clone();
            for _ in 0..levels {
                let mut object: Property =
                    serde_json::from_value(serde_json::json!({ "type": "object" }))
                        .expect("expected the object to read");
                object.properties = Some(
                    OrderedMap::try_from_entries(vec![("a".to_string(), Nested(property))])
                        .expect("one name"),
                );
                property = object;
            }
            let mut definition = read(&with_property(platform_value!({ "type": "string" })));
            definition.properties =
                OrderedMap::try_from_entries(vec![("a".to_string(), property)]).expect("one name");
            DocumentTypeDefinition::V0(definition)
        };
        // 126 members down, the schema is 255 values deep; one more, and it is 257
        let written = nested(126)
            .to_schema(platform_version)
            .expect("expected it to write");
        assert_eq!(
            DocumentTypeDefinition::try_from_schema(&written, platform_version)
                .expect("expected what was written to read back"),
            nested(126)
        );
        let error = nested(127)
            .to_schema(platform_version)
            .expect_err("expected a deeper schema to be refused")
            .to_string();
        assert!(error.contains("past the maximum of 256"), "{error}");
    });
}

/// A name is one of the names its keyword has, and an id is 32 bytes: neither is left to
/// registration, since no schema writes another.
#[test]
fn should_refuse_a_direction_and_an_id_no_schema_writes() {
    let reference = |order: Value, contract_id: Value| {
        with_property(platform_value!({
            "type": "array",
            "byteArray": true,
            "minItems": 32,
            "maxItems": 32,
            "contentMediaType": "application/x.dash.dpp.identifier",
            "refersTo": {
                "type": "deletableDocument",
                "contractId": contract_id,
                "documentType": "commitment",
                "findBy": { "hash": "." },
                "constraints": {
                    "chooseFirst": {
                        "among": "hash",
                        "validWhen": { "hash": { "function": "sys.hash.sha256d", "params": ["."] } },
                        "by": [order]
                    }
                }
            },
            "position": 0
        }))
    };
    let id = |length: usize| Value::Array(vec![Value::U64(7); length]);
    for order in [
        platform_value!("$createdAt"),
        platform_value!({ "$createdAt": "asc" }),
        platform_value!({ "$createdAt": "desc" }),
    ] {
        read(&reference(order, id(32)));
    }
    for (order, contract_id) in [
        (platform_value!({ "$createdAt": "sideways" }), id(32)),
        (platform_value!({ "$createdAt": "ASC" }), id(32)),
        (platform_value!("$createdAt"), id(31)),
        (platform_value!("$createdAt"), id(33)),
        (platform_value!("$createdAt"), id(0)),
    ] {
        let error = refusal(reference(order.clone(), contract_id.clone()));
        assert!(
            error.contains("does not read as a typed definition"),
            "{order} {contract_id}: {error}"
        );
    }

    let token_cost = |contract_id: Value| {
        let mut schema = with_property(platform_value!({ "type": "string", "position": 0 }));
        schema
            .set_value(
                "tokenCost",
                platform_value!({
                    "create": { "contractId": contract_id, "tokenPosition": 0, "amount": 1 }
                }),
            )
            .expect("sets");
        schema
    };
    read(&token_cost(id(32)));
    let error = refusal(token_cost(id(20)));
    assert!(
        error.contains("20 bytes are not the 32 of an id"),
        "{error}"
    );
}

/// A value that does not read is refused with the keywords that lead to it.
#[test]
fn should_say_where_a_value_does_not_read() {
    let mut schema = with_property(platform_value!({
        "type": "object",
        "properties": {
            "label": { "type": "string", "maxLength": "63", "position": 0 }
        },
        "additionalProperties": false,
        "position": 0
    }));
    let error = refusal(schema.clone());
    assert!(
        error.contains("at `properties.a.properties.label.maxLength`: invalid type: string"),
        "{error}"
    );

    schema = with_property(platform_value!({ "type": "i64", "position": 0 }));
    schema
        .set_value(
            "indices",
            platform_value!([{ "name": "byA", "contested": { "resolution": "vote" } }]),
        )
        .expect("sets");
    let error = refusal(schema);
    assert!(
        error.contains("at `indices.contested.resolution`"),
        "{error}"
    );

    let defs: BTreeMap<String, Value> = [(
        "label".to_string(),
        platform_value!({ "type": "string", "refersTo": { "type": "identity", "inList": 3 } }),
    )]
    .into();
    let error = SchemaDefinitions::try_from_schema_defs(&defs, PlatformVersion::latest())
        .expect_err("expected the definition to be refused")
        .to_string();
    assert!(
        error.contains("the definition `label`") && error.contains("at `refersTo.inList`"),
        "{error}"
    );
}

/// A document type that grants its actions by `permissions`: one rule naming one subject, one
/// naming several with a condition, in the order the author wrote them.
fn permission_schema() -> Value {
    platform_value!({
        "type": "object",
        "properties": {
            "body": { "type": "string", "maxLength": 256, "position": 0 }
        },
        "required": ["body"],
        "additionalProperties": false,
        "permissions": {
            "ownerEdits": { "roles": "$owner", "actions": ["replace", "delete"], "fields": ["body"] },
            "membersPost": {
                "roles": ["@member", "$contractOwner"],
                "actions": ["create"],
                "fields": ["*"],
                "when": { "equal": ["$actorId", "$ownerId"] }
            }
        }
    })
}

/// `permissions` is a keyword of the grammar: a schema declaring it reads as a definition,
/// writes back as it was written, rules in their order, and goes through its bytes unchanged.
#[test]
fn should_read_and_write_back_the_permissions_a_type_declares() {
    let platform_version = PlatformVersion::latest();
    let definition =
        DocumentTypeDefinition::try_from_schema(&permission_schema(), platform_version)
            .expect("expected the permissions to read");
    let DocumentTypeDefinition::V0(definition_v0) = &definition;
    let rules = definition_v0.permissions.as_ref().expect("permissions");
    let owner_edits = rules.get("ownerEdits").expect("ownerEdits");
    // One subject stays one, a list stays a list
    assert_eq!(owner_edits.roles, OneOrMany::One("$owner".to_string()));
    assert_eq!(
        owner_edits.actions,
        [PermissionAction::Replace, PermissionAction::Delete]
    );
    assert_eq!(owner_edits.when, None);
    let members_post = rules.get("membersPost").expect("membersPost");
    assert_eq!(
        members_post.roles,
        OneOrMany::Many(vec!["@member".to_string(), "$contractOwner".to_string()])
    );
    assert!(matches!(members_post.when, Some(Rule::Equal(..))));
    let written = definition
        .to_schema(platform_version)
        .expect("expected it to write");
    let expected: Value = permission_schema()
        .try_to_validating_json()
        .expect("expected the schema to convert")
        .into();
    assert_eq!(sorted_keywords(&written), sorted_keywords(&expected));
    let rule_names: Vec<String> = written
        .get_value("permissions")
        .expect("permissions")
        .as_map()
        .expect("a map")
        .iter()
        .map(|(name, _)| name.as_text().expect("a name").to_string())
        .collect();
    assert_eq!(rule_names, ["ownerEdits", "membersPost"]);
    let bytes = definition.serialize_to_bytes().expect("serializes");
    assert_eq!(
        DocumentTypeDefinition::deserialize_from_bytes_untrusted_exact(&bytes)
            .expect("deserializes"),
        definition
    );
}

/// The grammar holds a rule to its shape: both `roles` and `actions`, an action by one of the
/// names a rule may grant, and no keyword a rule does not have. What the subjects and fields
/// mean is registration's.
#[test]
fn should_refuse_a_permission_rule_of_another_shape() {
    for (what, rule) in [
        ("no actions", platform_value!({ "roles": "$owner" })),
        ("no roles", platform_value!({ "actions": ["delete"] })),
        (
            "an action by another name",
            platform_value!({ "roles": "$owner", "actions": ["edit"] }),
        ),
        (
            "a keyword a rule does not have",
            platform_value!({ "roles": "$owner", "actions": ["delete"], "subjects": [] }),
        ),
        (
            "a condition that is not one",
            platform_value!({ "roles": "$owner", "actions": ["delete"], "when": [] }),
        ),
    ] {
        let mut schema = permission_schema();
        schema
            .set_value("permissions", platform_value!({ "rule": rule }))
            .expect("sets");
        let error = refusal(schema);
        // Refused inside the rule, not as a keyword the grammar does not have
        assert!(error.contains("at `permissions.rule"), "{what}: {error}");
    }
}

/// A rule's actions are the compiled actions, in their order and spelling: a name the grammar
/// reads is one registration compiles, and the two orders agree.
#[test]
fn should_name_and_order_the_actions_as_the_compiled_rules_do() {
    use crate::data_contract::document_type::permissions::DocumentAction;
    // Exhaustive both ways: an action added to one side and not the other does not compile
    let compiled = |action: PermissionAction| match action {
        PermissionAction::Create => DocumentAction::Create,
        PermissionAction::Replace => DocumentAction::Replace,
        PermissionAction::Delete => DocumentAction::Delete,
        PermissionAction::Erase => DocumentAction::Erase,
        PermissionAction::Transfer => DocumentAction::Transfer,
        PermissionAction::UpdatePrice => DocumentAction::UpdatePrice,
        PermissionAction::Purchase => DocumentAction::Purchase,
    };
    let read = |action: DocumentAction| match action {
        DocumentAction::Create => PermissionAction::Create,
        DocumentAction::Replace => PermissionAction::Replace,
        DocumentAction::Delete => PermissionAction::Delete,
        DocumentAction::Erase => PermissionAction::Erase,
        DocumentAction::Transfer => PermissionAction::Transfer,
        DocumentAction::UpdatePrice => PermissionAction::UpdatePrice,
        DocumentAction::Purchase => PermissionAction::Purchase,
    };
    for (position, action) in DocumentAction::ALL.into_iter().enumerate() {
        let grammar = read(action);
        assert_eq!(compiled(grammar), action);
        assert_eq!(grammar.name(), action.wire_name());
        // The grammar's encoding position is the compiled order's
        assert_eq!(grammar as usize, position, "{action}");
    }
}

/// A code (`creationRestrictionMode` here) reads from a source that holds integers signed, as a
/// `platform_value::Value` read from a JavaScript number does, as it reads from JSON: the same
/// code, and nothing outside the codes declared.
#[test]
fn should_read_a_code_held_as_a_signed_integer_as_json_reads_it() {
    let read = |mode: Value| {
        platform_value::from_value::<DocumentTypeDefinitionV0>(platform_value!({
            "type": "object",
            "properties": { "a": { "type": "string", "maxLength": 5, "position": 0 } },
            "additionalProperties": false,
            "creationRestrictionMode": mode,
        }))
    };
    assert_eq!(
        read(Value::I64(2)).expect("expected a signed code to read"),
        read(Value::U64(2)).expect("expected an unsigned code to read")
    );
    assert!(read(Value::I64(-1)).is_err());
    assert!(read(Value::I64(3)).is_err());
}

/// A definition of objects nested `levels` members deep, built in Rust, so past what one
/// reads or decodes.
fn objects_nested(levels: usize) -> DocumentTypeDefinition {
    let mut property: Property = serde_json::from_value(serde_json::json!({ "type": "string" }))
        .expect("expected the leaf to read");
    for _ in 0..levels {
        let mut object: Property = serde_json::from_value(serde_json::json!({ "type": "object" }))
            .expect("expected the object to read");
        object.properties = Some(
            OrderedMap::try_from_entries(vec![("a".to_string(), Nested(property))])
                .expect("one name"),
        );
        property = object;
    }
    let mut definition = read(&with_property(platform_value!({ "type": "string" })));
    definition.properties =
        OrderedMap::try_from_entries(vec![("a".to_string(), property)]).expect("one name");
    DocumentTypeDefinition::V0(definition)
}

/// A definition whose one property gives a literal of `levels` lists inside one another as
/// an example, built in Rust, so past what one reads or decodes.
fn lists_nested(levels: usize) -> DocumentTypeDefinition {
    let mut literal = Literal::Unsigned(1);
    for _ in 0..levels {
        literal = Literal::List(vec![Nested(literal)]);
    }
    let mut property: Property = serde_json::from_value(serde_json::json!({ "type": "string" }))
        .expect("expected the property to read");
    property.examples = Some(vec![literal]);
    let mut definition = read(&with_property(platform_value!({ "type": "string" })));
    definition.properties =
        OrderedMap::try_from_entries(vec![("a".to_string(), property)]).expect("one name");
    DocumentTypeDefinition::V0(definition)
}

/// What writing `definition` as a schema answers, and what asking whether it would write
/// answers, each as the error it gives.
fn written_and_asked(
    definition: &DocumentTypeDefinition,
) -> (Result<(), String>, Result<(), String>) {
    let platform_version = PlatformVersion::latest();
    (
        definition
            .to_schema(platform_version)
            .map(|_| ())
            .map_err(|error| error.to_string()),
        definition
            .ensure_writes_as_schema(platform_version)
            .map_err(|error| error.to_string()),
    )
}

/// A build of a document type asks whether its definition would write as a schema, and writes
/// none. The answer is the one writing gives, with the same error, on both sides of both
/// bounds: the depth a schema registers, which objects reach first, and the depth a definition
/// holds, which a chain of lists reaches first.
#[test]
fn should_answer_whether_a_definition_writes_as_writing_it_does() {
    on_a_large_stack(|| {
        // Each member is two values deeper as a schema: 126 members down the schema is 255
        // values deep, and 127 down it is 257. Past 128 the definition itself is too deep
        for levels in [0, 1, 2, 125, 126, 127, 128, 129, 130] {
            let (written, asked) = written_and_asked(&objects_nested(levels));
            assert_eq!(asked, written, "{levels} objects");
            match levels {
                0..=126 => assert_eq!(written, Ok(()), "{levels} objects"),
                127 | 128 => {
                    assert!(
                        written.as_ref().is_err_and(|error| error
                            .contains("it nests 257 values deep, past the maximum of 256")),
                        "{levels} objects: {written:?}"
                    )
                }
                _ => assert!(
                    written.as_ref().is_err_and(
                        |error| error.contains("nesting depth 129 exceeds the maximum of 128")
                    ),
                    "{levels} objects: {written:?}"
                ),
            }
        }
        // A list is one value deeper as a schema, so the definition is too deep long before
        // its schema is
        for levels in [0, 1, 127, 128, 129, 130] {
            let (written, asked) = written_and_asked(&lists_nested(levels));
            assert_eq!(asked, written, "{levels} lists");
            match levels {
                0..=128 => assert_eq!(written, Ok(()), "{levels} lists"),
                _ => assert!(
                    written.as_ref().is_err_and(
                        |error| error.contains("nesting depth 129 exceeds the maximum of 128")
                    ),
                    "{levels} lists: {written:?}"
                ),
            }
        }
    });
}

/// The definitions of a contract are asked one by one, in the order of their names, as they
/// are written: the refusal is that of the first that does not write, named.
#[test]
fn should_answer_whether_the_definitions_of_a_contract_write_as_writing_them_does() {
    on_a_large_stack(|| {
        let platform_version = PlatformVersion::latest();
        let property_of = |definition: DocumentTypeDefinition| {
            let DocumentTypeDefinition::V0(definition) = definition;
            definition
                .properties
                .get("a")
                .expect("expected the property")
                .clone()
        };
        let definitions = |named: &[(&str, usize)]| {
            SchemaDefinitions::V0(
                named
                    .iter()
                    .map(|(name, levels)| (name.to_string(), property_of(objects_nested(*levels))))
                    .collect::<BTreeMap<_, _>>()
                    .into(),
            )
        };
        // A definition of a contract is one value less deep than the property of a document
        // type it is here: 127 members down it is 255 values deep, and 128 down it is 257
        for (named, refused) in [
            (vec![("a", 3), ("b", 127)], None),
            (
                vec![("a", 3), ("b", 128), ("c", 130)],
                Some("the definition `b` does not write as a schema: it nests 257 values deep"),
            ),
            (
                vec![("a", 130), ("b", 128)],
                Some(
                    "the definition `a` does not write as a schema: document type definition \
                     nesting depth 129",
                ),
            ),
            (vec![], None),
        ] {
            let definitions = definitions(&named);
            let written = definitions
                .to_schema_defs(platform_version)
                .map(|_| ())
                .map_err(|error| error.to_string());
            let asked = definitions
                .ensure_write_as_schema_defs(platform_version)
                .map_err(|error| error.to_string());
            assert_eq!(asked, written, "{named:?}");
            match refused {
                Some(name) => assert!(
                    written.as_ref().is_err_and(|error| error.contains(name)),
                    "{named:?}: {written:?}"
                ),
                None => assert_eq!(written, Ok(()), "{named:?}"),
            }
        }
    });
}

/// A bound written with a fraction or an exponent is the whole number it is only where a
/// float holds that number exactly. Past two to the 53rd power a float holds only some whole
/// numbers, so `9223372036854775807.0` is read as one more than was written: it is no whole
/// number of any type, and the bound is written as the integer it is.
#[test]
fn should_read_a_bound_with_a_fraction_as_a_whole_number_only_where_a_float_holds_it_exactly() {
    let number = |text: &str| -> serde_json::Number {
        serde_json::from_str(text).expect("expected a number")
    };
    assert!(ValueType::U8.holds_whole_number(&number("5.0")));
    assert!(ValueType::I64.holds_whole_number(&number("9007199254740992.0")));
    assert!(ValueType::I64.holds_whole_number(&number("-9007199254740992.0")));
    // Written as an integer, the largest value of each type is read exactly
    assert!(ValueType::I64.holds_whole_number(&number("9223372036854775807")));
    assert!(ValueType::U64.holds_whole_number(&number("18446744073709551615")));
    // Written with a fraction, it is another number than the one written
    assert!(!ValueType::I64.holds_whole_number(&number("9223372036854775807.0")));
    assert!(!ValueType::U64.holds_whole_number(&number("18446744073709551615.0")));
    assert!(!ValueType::I64.holds_whole_number(&number("9007199254740994.0")));
    assert!(!ValueType::U8.holds_whole_number(&number("5.5")));
}
