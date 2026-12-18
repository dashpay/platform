//! Every case here is checked both ways: as a definition, by this module, and as the schema
//! the definition writes back to, by the schema check. The two must give the same verdict.

use super::super::native_schema;
use super::{check_document_type_definition, check_document_type_definition_admitting_permissions};
use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::data_contract::document_type::definition::v0::support::SortedMap;
use crate::data_contract::document_type::definition::{DocumentTypeDefinition, SchemaDefinitions};
use crate::data_contract::document_type::DocumentType;
use crate::ProtocolError;
use platform_value::Value;
use platform_version::version::PlatformVersion;
use serde_json::{json, Value as JsonValue};
use std::collections::BTreeMap;

/// The name of the document type every case is checked as.
pub(super) const NAME: &str = "note";

/// Checks the document type `schema` declares, with the contract's `defs`, as a definition
/// and as the schema the definition writes back to, and requires the same verdict of both.
/// Returns the verdict on the definition. Panics on a schema that does not read as a
/// definition: such a case is made with [`checked_definition_both_ways`].
pub(super) fn checked_both_ways(
    schema: JsonValue,
    defs: Option<JsonValue>,
) -> Result<(), ProtocolError> {
    let platform_version = PlatformVersion::latest();
    let (schema, defs) = naming_integer_types(schema, defs);
    let definition =
        DocumentTypeDefinition::try_from_schema(&Value::from(schema), platform_version)
            .expect("expected the schema to read as a definition");
    let definitions = defs.map(|defs| {
        let defs: BTreeMap<String, Value> = Value::from(defs)
            .into_btree_string_map()
            .expect("expected the definitions to be an object");
        SchemaDefinitions::try_from_schema_defs(&defs, platform_version)
            .expect("expected the definitions to read as definitions")
    });
    checked_definition_both_ways(&definition, definitions.as_ref())
}

/// `schema` and the contract's `defs` with each `"type": "integer"` of a value that is stored
/// naming the type its bounds give in a contract that sizes its integers
/// (`DocumentType::schema_naming_integer_types`): the fixtures the schema check shares with
/// protocol version 15 say `integer`, where a definition names the type. What cannot be named
/// is returned as it is.
pub(super) fn naming_integer_types(
    schema: JsonValue,
    defs: Option<JsonValue>,
) -> (JsonValue, Option<JsonValue>) {
    let platform_version = PlatformVersion::latest();
    let json = |value: Value| value.try_into_validating_json().ok();
    let defs_map: Option<BTreeMap<String, Value>> = defs
        .clone()
        .and_then(|defs| Value::from(defs).into_btree_string_map().ok());
    let named_schema = DocumentType::schema_naming_integer_types(
        &Value::from(schema.clone()),
        defs_map.as_ref(),
        true,
        platform_version,
    )
    .ok()
    .flatten()
    .and_then(json)
    .unwrap_or(schema);
    let named_defs = defs_map
        .as_ref()
        .and_then(|defs| {
            DocumentType::schema_defs_naming_integer_types(defs, true, platform_version)
                .ok()
                .flatten()
        })
        .and_then(|defs| {
            defs.into_iter()
                .map(|(name, schema)| Some((name, json(schema)?)))
                .collect::<Option<serde_json::Map<String, JsonValue>>>()
        })
        .map(JsonValue::Object)
        .or(defs);
    (named_schema, named_defs)
}

/// [`checked_both_ways`] of a definition in hand, for a value no schema reads to.
pub(super) fn checked_definition_both_ways(
    definition: &DocumentTypeDefinition,
    definitions: Option<&SchemaDefinitions>,
) -> Result<(), ProtocolError> {
    let (as_schema, as_definition) =
        verdicts(definition, definitions).expect("expected the definition to write a schema");
    assert_eq!(
        as_schema.is_ok(),
        as_definition.is_ok(),
        "the definition and the schema it writes back to are judged differently\n\
         as a schema: {as_schema:?}\nas a definition: {as_definition:?}"
    );
    as_definition
}

type Verdict = Result<(), ProtocolError>;

/// The verdicts of the schema check on the schema `definition` writes back to, and of this
/// module on the definition. `None` when the definition does not write a schema the schema
/// check can take.
fn verdicts(
    definition: &DocumentTypeDefinition,
    definitions: Option<&SchemaDefinitions>,
) -> Option<(Verdict, Verdict)> {
    let platform_version = PlatformVersion::latest();
    let schema = definition.to_schema(platform_version).ok()?;
    let schema_defs = match definitions {
        Some(definitions) => Some(definitions.to_schema_defs(platform_version).ok()?),
        None => None,
    };
    let root = DocumentType::enrich_with_base_schema(
        schema,
        schema_defs.map(Value::from),
        platform_version,
    )
    .ok()?;
    let as_schema = native_schema::check_document_type_schema(&root, platform_version);
    let DocumentTypeDefinition::V0(definition) = definition;
    let as_definition = check_document_type_definition(
        NAME,
        definition,
        definitions.map(|SchemaDefinitions::V0(definitions)| definitions),
        platform_version,
    );
    Some((as_schema, as_definition))
}

// ---- the cases ----

const IDENTIFIER: &str = "application/x.dash.dpp.identifier";

/// `value` with the entries of the object `entries` set on it.
fn merged(mut value: JsonValue, entries: JsonValue) -> JsonValue {
    if let (Some(value), JsonValue::Object(entries)) = (value.as_object_mut(), entries) {
        value.extend(entries);
    }
    value
}

/// A document type with a `label` and the root `keywords`.
fn with_keywords(keywords: JsonValue) -> JsonValue {
    merged(
        json!({
            "type": "object",
            "properties": { "label": { "type": "string", "maxLength": 20, "position": 0 } },
            "additionalProperties": false,
        }),
        keywords,
    )
}

/// A document type with a `label` and the property `name` declared as `schema`.
fn with_property(name: &str, schema: JsonValue) -> JsonValue {
    let mut document = with_keywords(json!({}));
    document["properties"][name] = schema;
    document
}

/// An identifier property, with `entries` set on it.
fn identifier(entries: JsonValue) -> JsonValue {
    merged(
        json!({
            "type": "array",
            "byteArray": true,
            "minItems": 32,
            "maxItems": 32,
            "contentMediaType": IDENTIFIER,
            "position": 1,
        }),
        entries,
    )
}

/// A document type whose identifier property `r` refers to `reference`.
fn with_reference(reference: JsonValue) -> JsonValue {
    with_property("r", identifier(json!({ "refersTo": reference })))
}

/// A document type with an index, `index` set on one over `label`.
fn with_index(index: JsonValue) -> JsonValue {
    with_keywords(json!({
        "indices": [merged(json!({ "name": "byLabel", "properties": [{ "label": "asc" }] }), index)],
    }))
}

/// The document type of the rule cases, with `rule` its one `propertyConstraints` rule.
fn with_rule(rule: JsonValue) -> JsonValue {
    let mut schema = rule_cases()["schema"].clone();
    schema["propertyConstraints"] = json!({ "rule": rule });
    schema
}

fn rule_cases() -> JsonValue {
    serde_json::from_str(include_str!("../native_schema/rule_cases.json"))
        .expect("expected the rule cases to parse")
}

/// `length` letters.
fn letters(length: usize) -> String {
    "a".repeat(length)
}

/// A property path of `length` characters: names of letters joined by dots.
fn path_of(length: usize) -> String {
    let mut path = String::new();
    let mut left = length;
    while left > 64 {
        path.push_str(&letters(63));
        path.push('.');
        left -= 64;
    }
    path.push_str(&letters(left));
    path
}

/// A JSON object of `count` entries `<prefix><n>` mapped by `entry`.
fn entries(count: usize, prefix: &str, entry: impl Fn(usize) -> JsonValue) -> JsonValue {
    JsonValue::Object(
        (0..count)
            .map(|index| (format!("{prefix}{index}"), entry(index)))
            .collect(),
    )
}

/// Checks each case both ways, and requires the verdict it names: admitted or refused.
fn judged(cases: Vec<(&str, JsonValue, bool)>) {
    for (what, schema, admitted) in cases {
        eprintln!("case: {what}");
        let verdict = checked_both_ways(schema, None);
        assert_eq!(verdict.is_ok(), admitted, "{what}: {verdict:?}");
    }
}

#[test]
fn should_refuse_with_the_definition_error_at_the_keywords_an_author_writes() {
    let error = checked_both_ways(
        with_property(
            "body",
            json!({ "type": "string", "maxBytes": 0, "position": 1 }),
        ),
        None,
    )
    .expect_err("expected a maxBytes of 0 to be refused");
    let ProtocolError::ConsensusError(error) = error else {
        panic!("expected a consensus error, got {error:?}");
    };
    let ConsensusError::BasicError(BasicError::InvalidDocumentTypeDefinitionError(error)) = *error
    else {
        panic!("expected the definition error, got {error:?}");
    };
    assert_eq!(error.document_type_name(), NAME);
    assert_eq!(error.path(), "properties.body.maxBytes");

    // A comparison of a `where` is refused at its operator
    let error = checked_both_ways(
        with_reference(json!({
            "type": "permanentDocument",
            "documentType": "a",
            "findBy": { "a": "." },
            "where": { "a": { "lessThan": "$revision" } },
        })),
        None,
    )
    .expect_err("expected a bound that is no timestamp to be refused")
    .to_string();
    assert!(
        error.contains("`properties.r.refersTo.where.a.lessThan`"),
        "{error}"
    );
}

#[test]
fn should_hold_the_root_lists_and_names_to_the_schema_check() {
    judged(vec![
        (
            "required, once each",
            with_keywords(json!({ "required": ["label"] })),
            true,
        ),
        (
            "required twice",
            with_keywords(json!({ "required": ["label", "label"] })),
            false,
        ),
        (
            "a timestamp required twice, which the base schema takes out",
            with_keywords(json!({ "required": ["$createdAt", "$createdAt", "label"] })),
            true,
        ),
        (
            "$id required twice",
            with_keywords(json!({ "required": ["$id", "$id"] })),
            false,
        ),
        (
            "documentsSummable of 64 letters",
            with_keywords(json!({ "documentsSummable": letters(64) })),
            true,
        ),
        (
            "documentsSummable of 65 letters",
            with_keywords(json!({ "documentsSummable": letters(65) })),
            false,
        ),
        (
            "documentsAverageable not a word",
            with_keywords(json!({ "documentsAverageable": "a-b" })),
            false,
        ),
        (
            "documentsAverageable empty",
            with_keywords(json!({ "documentsAverageable": "" })),
            false,
        ),
        ("ttl 1", with_keywords(json!({ "ttl": 1 })), true),
        ("ttl 0", with_keywords(json!({ "ttl": 0 })), false),
        (
            "entrySize 1",
            with_keywords(json!({ "private": { "entrySize": 1 } })),
            true,
        ),
        (
            "entrySize 0",
            with_keywords(json!({ "private": { "entrySize": 0 } })),
            false,
        ),
        (
            "an entryPayload of 16 names of 64 characters",
            with_keywords(json!({
                "entryPayload": (0..16).map(|index| format!("{index:a>64}")).collect::<Vec<_>>(),
            })),
            true,
        ),
        (
            "an entryPayload of 17 names",
            with_keywords(json!({
                "entryPayload": (0..17).map(|index| format!("p{index}")).collect::<Vec<_>>(),
            })),
            false,
        ),
        (
            "an empty entryPayload",
            with_keywords(json!({ "entryPayload": [] })),
            false,
        ),
        (
            "an entryPayload name of 65 characters",
            with_keywords(json!({ "entryPayload": [letters(65)] })),
            false,
        ),
        (
            "an empty entryPayload name",
            with_keywords(json!({ "entryPayload": [""] })),
            false,
        ),
        (
            "an entryPayload name twice",
            with_keywords(json!({ "entryPayload": ["a", "a"] })),
            false,
        ),
        (
            "a dependentRequired list, empty",
            with_keywords(json!({ "dependentRequired": { "label": [] } })),
            true,
        ),
        (
            "a dependentRequired list naming one twice",
            with_keywords(json!({ "dependentRequired": { "label": ["a", "a"] } })),
            false,
        ),
        (
            "an empty dependentRequired",
            with_keywords(json!({ "dependentRequired": {} })),
            true,
        ),
    ]);
}

#[test]
fn should_hold_the_root_properties_to_the_schema_check() {
    let property = |position: usize| json!({ "type": "i64", "position": position });
    judged(vec![
        (
            "100 properties",
            with_keywords(json!({ "properties": entries(100, "p", property) })),
            true,
        ),
        (
            "101 properties",
            with_keywords(json!({ "properties": entries(101, "p", property) })),
            false,
        ),
        (
            "no property",
            with_keywords(json!({ "properties": {} })),
            false,
        ),
        (
            "a property name that is not a word",
            with_property("a-b", json!({ "type": "i64", "position": 1 })),
            false,
        ),
        (
            "a property name of 65 letters",
            with_property(&letters(65), json!({ "type": "i64", "position": 1 })),
            false,
        ),
        (
            "a system property with keywords the schema check passes over",
            with_property(
                "$createdAt",
                json!({ "type": "object", "additionalProperties": true }),
            ),
            true,
        ),
        (
            "a system property with a pattern that does not compile",
            with_property("$createdAt", json!({ "type": "string", "pattern": "(" })),
            false,
        ),
        (
            "a system property with a pattern that does not compile in a contains",
            with_property(
                "$updatedAt",
                json!({ "type": "array", "contains": { "items": { "pattern": "[" } } }),
            ),
            false,
        ),
    ]);
}

#[test]
fn should_hold_the_aggregates_of_a_document_type_to_what_they_need() {
    judged(vec![
        (
            "rangeAverageable with documentsAverageable",
            with_keywords(json!({ "rangeAverageable": true, "documentsAverageable": "label" })),
            true,
        ),
        (
            "rangeAverageable alone",
            with_keywords(json!({ "rangeAverageable": false })),
            false,
        ),
        (
            "rangeSummable with documentsSummable",
            with_keywords(json!({ "rangeSummable": true, "documentsSummable": "label" })),
            true,
        ),
        (
            "rangeSummable with documentsAverageable",
            with_keywords(json!({ "rangeSummable": true, "documentsAverageable": "label" })),
            true,
        ),
        (
            "rangeSummable alone",
            with_keywords(json!({ "rangeSummable": true })),
            false,
        ),
    ]);
}

#[test]
fn should_hold_moderator_abilities_fees_and_costs_to_their_ranges() {
    let abilities =
        |abilities: JsonValue| with_keywords(json!({ "moderatorAbilities": abilities }));
    let fees = |fees: JsonValue| with_keywords(json!({ "actionFees": fees }));
    let cost = |cost: JsonValue| with_keywords(json!({ "tokenCost": { "create": cost } }));
    judged(vec![
        ("no ability", abilities(json!({})), false),
        ("delete", abilities(json!({ "delete": true })), true),
        (
            "deleteWithin 1",
            abilities(json!({ "deleteWithin": 1 })),
            true,
        ),
        (
            "deleteWithin 0",
            abilities(json!({ "deleteWithin": 0 })),
            false,
        ),
        (
            "an empty deleteSettled",
            abilities(json!({ "deleteSettled": {} })),
            false,
        ),
        (
            "31 approvals",
            abilities(json!({ "deleteSettled": { "approvals": 31 } })),
            true,
        ),
        (
            "32 approvals",
            abilities(json!({ "deleteSettled": { "approvals": 32 } })),
            false,
        ),
        (
            "no approval",
            abilities(json!({ "deleteSettled": { "approvals": 0 } })),
            false,
        ),
        (
            "changeFields",
            abilities(json!({ "changeFields": ["label"] })),
            true,
        ),
        (
            "no changeFields",
            abilities(json!({ "changeFields": [] })),
            false,
        ),
        (
            "an empty field kept",
            abilities(json!({ "deleteKeepsFields": [""] })),
            false,
        ),
        (
            "a field kept twice",
            abilities(json!({ "deleteKeepsFields": ["label", "label"] })),
            false,
        ),
        ("no fee", fees(json!({})), true),
        (
            "a fee naming no share",
            fees(json!({ "create": {} })),
            false,
        ),
        (
            "a share of i64::MAX",
            fees(json!({ "create": { "owner": i64::MAX } })),
            true,
        ),
        (
            "a share past i64::MAX",
            fees(json!({ "purchase": { "moderators": i64::MAX as u64 + 1 } })),
            false,
        ),
        (
            "token position 65535",
            cost(json!({ "tokenPosition": 65535, "amount": 1 })),
            true,
        ),
        (
            "token position 65536",
            cost(json!({ "tokenPosition": 65536, "amount": 1 })),
            false,
        ),
        (
            "no token",
            cost(json!({ "tokenPosition": 0, "amount": 0 })),
            false,
        ),
        (
            "the most tokens",
            cost(json!({ "tokenPosition": 0, "amount": 281_474_976_710_655u64 })),
            true,
        ),
        (
            "past the most tokens",
            cost(json!({ "tokenPosition": 0, "amount": 281_474_976_710_656u64 })),
            false,
        ),
    ]);
}

#[test]
fn should_hold_the_keywords_of_a_property_to_their_values() {
    let string = |entries: JsonValue| {
        with_property(
            "body",
            merged(json!({ "type": "string", "position": 1 }), entries),
        )
    };
    judged(vec![
        ("a $id anchor", string(json!({ "$id": "#body" })), true),
        (
            "a $id that is no anchor",
            string(json!({ "$id": "body" })),
            false,
        ),
        ("maxBytes 1", string(json!({ "maxBytes": 1 })), true),
        ("maxBytes 0", string(json!({ "maxBytes": 0 })), false),
        (
            "requiredSince 1",
            string(json!({ "requiredSince": 1 })),
            true,
        ),
        (
            "requiredSince 0",
            string(json!({ "requiredSince": 0 })),
            false,
        ),
        ("an enum", string(json!({ "enum": ["a", "b"] })), true),
        ("an empty enum", string(json!({ "enum": [] })), false),
        (
            "an enum member twice",
            string(json!({ "enum": ["a", "a"] })),
            false,
        ),
        (
            "0.0 and -0.0 in an enum",
            string(json!({ "enum": [0.0, -0.0] })),
            false,
        ),
        (
            "1 and 1.0 in a short enum",
            string(json!({ "enum": [1, 1.0] })),
            false,
        ),
        (
            "1 and 1.0 in a long enum, which tells them apart",
            string(
                json!({ "enum": (2..16).map(|n| json!(n)).chain([json!(1), json!(1.0)]).collect::<Vec<_>>() }),
            ),
            true,
        ),
        (
            "a list of kinds",
            string(json!({ "type": ["string", "null"] })),
            true,
        ),
        (
            "a kind listed twice",
            string(json!({ "type": ["string", "string"] })),
            false,
        ),
        ("no kind listed", string(json!({ "type": [] })), false),
        (
            "a pattern",
            string(json!({ "pattern": "^a+$", "maxLength": 5 })),
            true,
        ),
        (
            "a pattern that does not compile",
            string(json!({ "pattern": "(", "maxLength": 5 })),
            false,
        ),
        (
            "a pattern without maxLength",
            string(json!({ "pattern": "^a+$" })),
            false,
        ),
        (
            "a format with maxLength 50000",
            string(json!({ "format": "email", "maxLength": 50000 })),
            true,
        ),
        (
            "a format with maxLength 50001",
            string(json!({ "format": "email", "maxLength": 50001 })),
            false,
        ),
        (
            "required, once each",
            string(json!({ "required": ["a"] })),
            true,
        ),
        (
            "required twice",
            string(json!({ "required": ["a", "a"] })),
            false,
        ),
        (
            "a dependentRequired",
            string(json!({ "dependentRequired": { "a": ["b"] } })),
            true,
        ),
        (
            "an empty dependentRequired",
            string(json!({ "dependentRequired": {} })),
            false,
        ),
        (
            "a dependentRequired naming one twice",
            string(json!({ "dependentRequired": { "a": ["b", "b"] } })),
            false,
        ),
        (
            "byteArray on a string",
            string(json!({ "byteArray": true })),
            false,
        ),
        (
            "items on a string",
            string(json!({ "items": { "type": "string" } })),
            false,
        ),
        (
            "maxBytes on a string",
            string(json!({ "maxBytes": 5 })),
            true,
        ),
        (
            "maxBytes on an integer",
            with_property("n", json!({ "type": "i64", "maxBytes": 5, "position": 1 })),
            false,
        ),
    ]);
}

/// A property, and the element of a typed array, names the integer type it is stored as,
/// and its `minimum`, `maximum`, `enum` and `const` are whole numbers inside that type.
#[test]
fn should_hold_an_integer_property_to_the_type_it_names() {
    let integer =
        |entries: JsonValue| with_property("n", merged(json!({ "position": 1 }), entries));
    let list = |items: JsonValue, entries: JsonValue| {
        with_property(
            "list",
            merged(
                json!({ "type": "array", "items": items, "maxItems": 3, "position": 1 }),
                entries,
            ),
        )
    };
    judged(vec![
        (
            "a u8 with the bounds of its type",
            integer(json!({ "type": "u8", "minimum": 0, "maximum": 255 })),
            true,
        ),
        (
            "a u8 with a maximum past its type",
            integer(json!({ "type": "u8", "maximum": 256 })),
            false,
        ),
        (
            "an i8 with a minimum below its type",
            integer(json!({ "type": "i8", "minimum": -129 })),
            false,
        ),
        (
            "a u64 with the maximum of its type",
            integer(json!({ "type": "u64", "maximum": u64::MAX })),
            true,
        ),
        (
            "an i64 with the minimum of its type",
            integer(json!({ "type": "i64", "minimum": i64::MIN })),
            true,
        ),
        (
            "a u8 with a bound written with a fraction of zero",
            integer(json!({ "type": "u8", "maximum": 10.0 })),
            true,
        ),
        (
            "a u8 with a bound that is no whole number",
            integer(json!({ "type": "u8", "maximum": 1.5 })),
            false,
        ),
        (
            "a u8 with an enum inside its type",
            integer(json!({ "type": "u8", "enum": [1, 2, 255] })),
            true,
        ),
        (
            "a u8 with an enum member past its type",
            integer(json!({ "type": "u8", "enum": [1, 256] })),
            false,
        ),
        (
            "a u8 with an enum member that is no number",
            integer(json!({ "type": "u8", "enum": [1, "a"] })),
            false,
        ),
        (
            "an i16 with a const inside its type",
            integer(json!({ "type": "i16", "const": -5 })),
            true,
        ),
        (
            "a u8 with a const below its type",
            integer(json!({ "type": "u8", "const": -1 })),
            false,
        ),
        (
            "elements of a u16 inside its type",
            list(json!({ "type": "u16", "maximum": 65535 }), json!({})),
            true,
        ),
        (
            "elements of a u16 with a maximum past its type",
            list(json!({ "type": "u16", "maximum": 65536 }), json!({})),
            false,
        ),
        (
            "elements of an i8 with an enum member below its type",
            list(json!({ "type": "i8", "enum": [-129] }), json!({})),
            false,
        ),
        // A `contains` stores nothing: `integer` there is any whole number, and holds bounds
        // no type does
        (
            "a contains of any integer",
            list(
                json!({ "type": "i8" }),
                json!({ "contains": { "type": "integer", "minimum": -1e30 } }),
            ),
            true,
        ),
    ]);
}

/// A definition whose stored value says `integer` is refused: it names no type to store the
/// value as. The schema it writes back to is one the schema check admits, since that check
/// also reads the contracts a node keeps as JSON schemas, written before a property named
/// its type: the one rule of a definition, with the form of a `$ref`, that the schema check
/// does not make of the schema.
#[test]
fn should_refuse_a_definition_that_names_no_integer_type() {
    for (what, property) in [
        (
            "a property",
            json!({ "type": "integer", "minimum": 0, "maximum": 9, "position": 1 }),
        ),
        (
            "a member of an object",
            json!({
                "type": "object",
                "properties": { "a": { "type": "integer", "position": 0 } },
                "additionalProperties": false,
                "position": 1,
            }),
        ),
        (
            "the elements of a typed array",
            json!({ "type": "array", "items": { "type": "integer" }, "maxItems": 3, "position": 1 }),
        ),
    ] {
        // Read as the grammar reads it: the reader of a schema refuses it before this check
        let definition: DocumentTypeDefinition =
            serde_json::from_value(with_property("n", property)).expect("expected the grammar");
        let (as_schema, as_definition) =
            verdicts(&definition, None).expect("expected the definition to write a schema");
        assert!(as_schema.is_ok(), "{what}: {as_schema:?}");
        let refusal = as_definition.expect_err(what);
        assert!(
            refusal
                .to_string()
                .contains("names no type a value is stored as"),
            "{what}: {refusal}"
        );
    }
}

#[test]
fn should_hold_the_numbers_of_a_property_to_the_schema_check() {
    let number = |entries: JsonValue| {
        with_property(
            "n",
            merged(json!({ "type": "number", "position": 1 }), entries),
        )
    };
    judged(vec![
        ("multipleOf 0.5", number(json!({ "multipleOf": 0.5 })), true),
        ("multipleOf 1", number(json!({ "multipleOf": 1 })), true),
        ("multipleOf 0", number(json!({ "multipleOf": 0 })), false),
        (
            "multipleOf 0.0",
            number(json!({ "multipleOf": 0.0 })),
            false,
        ),
        (
            "multipleOf -0.0",
            number(json!({ "multipleOf": -0.0 })),
            false,
        ),
        ("multipleOf -1", number(json!({ "multipleOf": -1 })), false),
        (
            "multipleOf 5e-324",
            number(json!({ "multipleOf": 5e-324 })),
            true,
        ),
    ]);
}

#[test]
fn should_hold_generated_and_encrypted_properties_to_what_they_need() {
    let generated = |kind: &str, function: &str, params: JsonValue| {
        with_property(
            "g",
            json!({
                "type": kind,
                "maxLength": 20,
                "position": 1,
                "generatedFrom": { "function": function, "params": params },
            }),
        )
    };
    let lowercase = "sys.stringTransformations.lowercase";
    let encrypted = |entries: JsonValue| {
        with_property(
            "secret",
            merged(
                json!({
                    "type": "array",
                    "byteArray": true,
                    "maxItems": 64,
                    "position": 1,
                    "encryptedFor": {
                        "recipient": "$ownerId",
                        "recipientKey": "k",
                        "senderKey": "s",
                        "scheme": "ecdh-secp256k1-aes256-cbc",
                    },
                }),
                entries,
            ),
        )
    };
    judged(vec![
        (
            "a generated string",
            generated("string", lowercase, json!(["label"])),
            true,
        ),
        (
            "a generated integer of a string function",
            generated("i64", lowercase, json!(["label"])),
            false,
        ),
        (
            "token decimals as an integer",
            generated("i64", "sys.tokens.decimals", json!(["label"])),
            true,
        ),
        (
            "token decimals as a string",
            generated("string", "sys.tokens.decimals", json!(["label"])),
            false,
        ),
        (
            "no parameter",
            generated("string", lowercase, json!([])),
            false,
        ),
        (
            "16 parameters of 256 characters",
            generated("string", lowercase, json!(vec![letters(256); 16])),
            true,
        ),
        (
            "17 parameters",
            generated("string", lowercase, json!(vec!["a"; 17])),
            false,
        ),
        (
            "a parameter of 257 characters",
            generated("string", lowercase, json!([letters(257)])),
            false,
        ),
        (
            "an empty parameter",
            generated("string", lowercase, json!([""])),
            false,
        ),
        (
            "generatedFrom beside a $ref",
            with_property(
                "g",
                json!({
                    "type": "string",
                    "$ref": "#/$defs/x",
                    "position": 1,
                    "generatedFrom": { "function": lowercase, "params": ["label"] },
                }),
            ),
            false,
        ),
        ("encrypted bytes", encrypted(json!({})), true),
        (
            "encrypted bytes with a recipient of 256 characters",
            encrypted(json!({ "encryptedFor": {
                "recipient": letters(256), "recipientKey": "k", "senderKey": "s",
                "scheme": "ecdh-secp256k1-aes256-cbc",
            } })),
            true,
        ),
        (
            "encrypted bytes with a recipient of 257 characters",
            encrypted(json!({ "encryptedFor": {
                "recipient": letters(257), "recipientKey": "k", "senderKey": "s",
                "scheme": "ecdh-secp256k1-aes256-cbc",
            } })),
            false,
        ),
        (
            "encrypted bytes with an empty sender key",
            encrypted(json!({ "encryptedFor": {
                "recipient": "$ownerId", "recipientKey": "k", "senderKey": "",
                "scheme": "ecdh-secp256k1-aes256-cbc",
            } })),
            false,
        ),
        (
            "encrypted identifier",
            encrypted(json!({ "contentMediaType": IDENTIFIER, "minItems": 32, "maxItems": 32 })),
            false,
        ),
        (
            "encrypted bytes of no type",
            with_property(
                "secret",
                json!({
                    "byteArray": true,
                    "properties": { "a": { "type": "string", "maxLength": 5, "position": 0 } },
                    "additionalProperties": false,
                    "position": 1,
                    "encryptedFor": {
                        "recipient": "$ownerId", "recipientKey": "k", "senderKey": "s",
                        "scheme": "ecdh-secp256k1-aes256-cbc",
                    },
                }),
            ),
            false,
        ),
        (
            "an encrypted array that is not of bytes",
            with_property(
                "secret",
                json!({
                    "type": "array",
                    "maxItems": 64,
                    "items": { "type": "i64" },
                    "position": 1,
                    "encryptedFor": {
                        "recipient": "$ownerId", "recipientKey": "k", "senderKey": "s",
                        "scheme": "ecdh-secp256k1-aes256-cbc",
                    },
                }),
            ),
            false,
        ),
        (
            "encrypted text",
            with_property(
                "secret",
                json!({
                    "type": "string",
                    "maxLength": 64,
                    "position": 1,
                    "encryptedFor": {
                        "recipient": "$ownerId", "recipientKey": "k", "senderKey": "s",
                        "scheme": "ecdh-secp256k1-aes256-cbc",
                    },
                }),
            ),
            false,
        ),
    ]);
}

#[test]
fn should_hold_identifiers_and_arrays_to_their_shape() {
    let array = |entries: JsonValue| {
        with_property(
            "list",
            merged(json!({ "type": "array", "position": 1 }), entries),
        )
    };
    judged(vec![
        (
            "an identifier",
            with_property("id", identifier(json!({}))),
            true,
        ),
        (
            "an identifier of 31 bytes",
            with_property("id", identifier(json!({ "minItems": 31 }))),
            false,
        ),
        (
            "an identifier with uniqueItems",
            with_property("id", identifier(json!({ "uniqueItems": false }))),
            false,
        ),
        (
            "an identifier with a distinctFrom of 256 characters",
            with_property("id", identifier(json!({ "distinctFrom": letters(256) }))),
            true,
        ),
        (
            "an identifier with a distinctFrom of 257 characters",
            with_property("id", identifier(json!({ "distinctFrom": letters(257) }))),
            false,
        ),
        (
            "distinctFrom on bytes",
            array(json!({ "byteArray": true, "maxItems": 32, "distinctFrom": "$ownerId" })),
            false,
        ),
        (
            "bytes",
            array(json!({ "byteArray": true, "maxItems": 4 })),
            true,
        ),
        (
            "bytes with items",
            array(
                json!({ "byteArray": true, "maxItems": 4, "items": { "type": "string", "maxLength": 1 } }),
            ),
            false,
        ),
        (
            "a typed array",
            array(json!({ "maxItems": 4, "items": { "type": "i64" } })),
            true,
        ),
        (
            "a typed array without maxItems",
            array(json!({ "items": { "type": "i64" } })),
            false,
        ),
        (
            "an array without items",
            array(json!({ "maxItems": 4 })),
            false,
        ),
        (
            "a typed array of a media type",
            array(
                json!({ "maxItems": 4, "contentMediaType": "text/plain", "items": { "type": "i64" } }),
            ),
            false,
        ),
        (
            "an array whose contains has keywords the schema check passes over",
            array(json!({
                "maxItems": 4,
                "items": { "type": "i64" },
                "contains": { "additionalProperties": true, "minimum": 2 },
            })),
            true,
        ),
        (
            "an array whose contains has a pattern that does not compile",
            array(json!({
                "maxItems": 4,
                "items": { "type": "string", "maxLength": 3 },
                "contains": { "pattern": "(" },
            })),
            false,
        ),
        (
            "an identifier of a list of kinds without byteArray",
            with_property(
                "id",
                json!({
                    "type": ["array", "null"], "contentMediaType": IDENTIFIER,
                    "minItems": 32, "maxItems": 32, "position": 1,
                }),
            ),
            false,
        ),
        (
            "bytes referring to an identity without the identifier media type",
            array(json!({
                "byteArray": true, "minItems": 32, "maxItems": 32,
                "refersTo": { "type": "identity" },
            })),
            false,
        ),
        (
            "bytes distinct from the owner without the identifier media type",
            array(json!({
                "byteArray": true, "minItems": 32, "maxItems": 32, "distinctFrom": "$ownerId",
            })),
            false,
        ),
        (
            "an identifier of no type referring to an identity",
            with_property(
                "id",
                json!({
                    "byteArray": true, "contentMediaType": IDENTIFIER,
                    "minItems": 32, "maxItems": 32, "position": 1,
                    "properties": { "a": { "type": "string", "maxLength": 5, "position": 0 } },
                    "additionalProperties": false,
                    "refersTo": { "type": "identity" },
                }),
            ),
            false,
        ),
        (
            "a string referring to an identity",
            with_property(
                "id",
                json!({ "type": "string", "maxLength": 5, "position": 1, "refersTo": { "type": "identity" } }),
            ),
            false,
        ),
        (
            "a string distinct from the owner",
            with_property(
                "id",
                json!({ "type": "string", "maxLength": 5, "position": 1, "distinctFrom": "$ownerId" }),
            ),
            false,
        ),
        (
            "a string found by a lookup",
            with_property(
                "id",
                json!({ "type": "string", "maxLength": 5, "position": 1,
                    "refersTo": { "type": "permanentDocument", "documentType": "a", "findBy": { "a": "." } } }),
            ),
            true,
        ),
        (
            "an integer found by a lookup",
            with_property(
                "id",
                json!({ "type": "i64", "position": 1,
                    "refersTo": { "type": "permanentDocument", "documentType": "a", "findBy": { "a": "." } } }),
            ),
            false,
        ),
    ]);
}

#[test]
fn should_hold_objects_to_their_members() {
    let member =
        |position: usize| json!({ "type": "string", "maxLength": 5, "position": position });
    let object = |entries: JsonValue| {
        with_property(
            "meta",
            merged(
                json!({
                    "type": "object",
                    "properties": { "a": member(0) },
                    "additionalProperties": false,
                    "position": 1,
                }),
                entries,
            ),
        )
    };
    judged(vec![
        ("an object", object(json!({})), true),
        (
            "an open object",
            object(json!({ "additionalProperties": true })),
            false,
        ),
        (
            "an object of 100 members",
            object(json!({ "properties": entries(100, "m", member) })),
            true,
        ),
        (
            "an object of 101 members",
            object(json!({ "properties": entries(101, "m", member) })),
            false,
        ),
        (
            "an object of no member",
            object(json!({ "properties": {} })),
            false,
        ),
        (
            "a member without a position",
            object(json!({ "properties": { "a": { "type": "string", "maxLength": 5 } } })),
            false,
        ),
        (
            "a member name that is not a word",
            object(json!({ "properties": { "a.b": member(0) } })),
            false,
        ),
        (
            "an object without properties",
            with_property(
                "meta",
                json!({ "type": "object", "additionalProperties": false, "position": 1 }),
            ),
            false,
        ),
        (
            "an object without additionalProperties",
            with_property(
                "meta",
                json!({ "type": "object", "properties": { "a": member(0) }, "position": 1 }),
            ),
            false,
        ),
        (
            "a property of no type without properties",
            with_property("meta", json!({ "position": 1, "description": "x" })),
            false,
        ),
        (
            "a property of no type with a $ref",
            with_property("meta", json!({ "$ref": "#/$defs/x", "position": 1 })),
            true,
        ),
        (
            "a $ref that is no anchor",
            with_property("meta", json!({ "$ref": "x", "position": 1 })),
            false,
        ),
    ]);
}

#[test]
fn should_hold_the_element_of_a_typed_array_to_its_keywords() {
    let elements = |items: JsonValue| {
        with_property(
            "list",
            json!({ "type": "array", "maxItems": 4, "position": 1, "items": items }),
        )
    };
    judged(vec![
        (
            "strings",
            elements(json!({ "type": "string", "maxLength": 3 })),
            true,
        ),
        (
            "an element with a position",
            elements(json!({ "type": "string", "position": 0 })),
            false,
        ),
        (
            "an element with no type",
            elements(json!({ "description": "x" })),
            false,
        ),
        ("objects", elements(json!({ "type": "object" })), false),
        (
            "a list of kinds",
            elements(json!({ "type": ["string"] })),
            false,
        ),
        (
            "bytes",
            elements(json!({ "type": "array", "byteArray": true, "maxItems": 4 })),
            true,
        ),
        (
            "arrays that are not bytes",
            elements(json!({ "type": "array", "maxItems": 4 })),
            false,
        ),
        (
            "bytes with an enum",
            elements(json!({ "type": "array", "byteArray": true, "enum": [[1]] })),
            false,
        ),
        (
            "byteArray on strings",
            elements(json!({ "type": "string", "byteArray": true })),
            false,
        ),
        (
            "strings of an enum",
            elements(json!({ "type": "string", "enum": ["a", "b"] })),
            true,
        ),
        (
            "strings of an enum with a number",
            elements(json!({ "type": "string", "enum": ["a", 1] })),
            false,
        ),
        (
            "integers of an enum",
            elements(json!({ "type": "i8", "enum": [1, 2.0, -3] })),
            true,
        ),
        (
            "integers of an enum with a fraction",
            elements(json!({ "type": "i64", "enum": [1.5] })),
            false,
        ),
        (
            "numbers of an enum",
            elements(json!({ "type": "number", "enum": [1.5, 2] })),
            true,
        ),
        (
            "numbers of an enum with a text",
            elements(json!({ "type": "number", "enum": ["1"] })),
            false,
        ),
        (
            "booleans of an enum",
            elements(json!({ "type": "boolean", "enum": [true] })),
            true,
        ),
        (
            "booleans of an enum with null",
            elements(json!({ "type": "boolean", "enum": [null] })),
            false,
        ),
        (
            "an empty enum",
            elements(json!({ "type": "string", "enum": [] })),
            false,
        ),
        (
            "an enum member twice",
            elements(json!({ "type": "string", "enum": ["a", "a"] })),
            false,
        ),
        (
            "integers with whole bounds",
            elements(json!({ "type": "u8", "minimum": 1.0, "maximum": 5 })),
            true,
        ),
        (
            "integers with a bound of a fraction",
            elements(json!({ "type": "i64", "minimum": 1.5 })),
            false,
        ),
        (
            "numbers with a bound of a fraction",
            elements(json!({ "type": "number", "minimum": 1.5 })),
            true,
        ),
        (
            "strings of maxBytes 1",
            elements(json!({ "type": "string", "maxBytes": 1 })),
            true,
        ),
        (
            "strings of maxBytes 0",
            elements(json!({ "type": "string", "maxBytes": 0 })),
            false,
        ),
        (
            "integers of maxBytes",
            elements(json!({ "type": "i64", "maxBytes": 3 })),
            false,
        ),
        (
            "strings of a pattern",
            elements(json!({ "type": "string", "pattern": "a", "maxLength": 3 })),
            true,
        ),
        (
            "strings of a pattern without maxLength",
            elements(json!({ "type": "string", "pattern": "a" })),
            false,
        ),
        (
            "strings of a pattern that does not compile",
            elements(json!({ "type": "string", "pattern": "(", "maxLength": 3 })),
            false,
        ),
        (
            "integers of multipleOf 0",
            elements(json!({ "type": "i64", "multipleOf": 0 })),
            false,
        ),
        (
            "identifiers referring to identities",
            elements(json!({
                "type": "array", "byteArray": true, "minItems": 32, "maxItems": 32,
                "contentMediaType": IDENTIFIER, "refersTo": { "type": "identity" },
            })),
            true,
        ),
        (
            "identifiers referring to identity keys",
            elements(json!({
                "type": "array", "byteArray": true, "minItems": 32, "maxItems": 32,
                "contentMediaType": IDENTIFIER,
                "refersTo": { "type": "identityPublicKey", "keyIdProperty": "k" },
            })),
            false,
        ),
        (
            "strings referring to identities",
            elements(json!({ "type": "string", "refersTo": { "type": "identity" } })),
            false,
        ),
        (
            "bytes referring to identities without the identifier media type",
            elements(json!({
                "type": "array", "byteArray": true, "minItems": 32, "maxItems": 32,
                "refersTo": { "type": "identity" },
            })),
            false,
        ),
        (
            "strings of the identifier media type",
            elements(json!({
                "type": "string", "minItems": 32, "maxItems": 32,
                "contentMediaType": IDENTIFIER,
            })),
            false,
        ),
        (
            "identifiers of 31 bytes",
            elements(json!({
                "type": "array", "byteArray": true, "minItems": 31, "maxItems": 32,
                "contentMediaType": IDENTIFIER,
            })),
            false,
        ),
        (
            "identifiers distinct from 256 characters",
            elements(json!({
                "type": "array", "byteArray": true, "minItems": 32, "maxItems": 32,
                "contentMediaType": IDENTIFIER, "distinctFrom": letters(256),
            })),
            true,
        ),
        (
            "identifiers distinct from 257 characters",
            elements(json!({
                "type": "array", "byteArray": true, "minItems": 32, "maxItems": 32,
                "contentMediaType": IDENTIFIER, "distinctFrom": letters(257),
            })),
            false,
        ),
    ]);
}

#[test]
fn should_hold_the_contract_definitions_to_the_schema_check() {
    let referring = with_property("meta", json!({ "$ref": "#/$defs/name", "position": 1 }));
    let def = json!({ "type": "string", "maxLength": 5 });
    let mut cases = vec![
        ("a definition", json!({ "name": def }), true),
        ("no definition", json!({}), false),
        (
            "a definition name that is not a word",
            json!({ "a-b": def }),
            false,
        ),
        (
            "an open object as a definition",
            json!({ "name": { "type": "object", "properties": { "a": { "type": "string", "position": 0 } }, "additionalProperties": true } }),
            false,
        ),
        (
            "a definition of maxBytes 0",
            json!({ "name": { "type": "string", "maxBytes": 0 } }),
            false,
        ),
        ("100 definitions", entries(100, "d", |_| def.clone()), true),
        ("101 definitions", entries(101, "d", |_| def.clone()), false),
    ];
    for (what, defs, admitted) in cases.drain(..) {
        eprintln!("case: {what}");
        let verdict = checked_both_ways(referring.clone(), Some(defs));
        assert_eq!(verdict.is_ok(), admitted, "{what}: {verdict:?}");
    }
    // Definitions held in hand, empty: what a contract with an empty `$defs` passes
    let definition =
        DocumentTypeDefinition::try_from_schema(&Value::from(referring), PlatformVersion::latest())
            .expect("expected the schema to read as a definition");
    let empty = SchemaDefinitions::V0(SortedMap::from(BTreeMap::new()));
    assert!(checked_definition_both_ways(&definition, Some(&empty)).is_err());
}

#[test]
fn should_hold_indexes_to_their_counts_and_names() {
    let index = |position: usize| json!({ "name": format!("i{position}"), "properties": [{ "label": "asc" }] });
    let many_properties = |count: usize| json!({ "properties": (0..count).map(|position| json!({ format!("p{position}"): "asc" })).collect::<Vec<_>>() });
    judged(vec![
        (
            "10 indexes",
            with_keywords(json!({ "indices": (0..10).map(index).collect::<Vec<_>>() })),
            true,
        ),
        (
            "11 indexes",
            with_keywords(json!({ "indices": (0..11).map(index).collect::<Vec<_>>() })),
            false,
        ),
        ("no index", with_keywords(json!({ "indices": [] })), false),
        (
            "a name of 32 characters",
            with_index(json!({ "name": letters(32) })),
            true,
        ),
        (
            "a name of 33 characters",
            with_index(json!({ "name": letters(33) })),
            false,
        ),
        ("an empty name", with_index(json!({ "name": "" })), false),
        ("10 properties", with_index(many_properties(10)), true),
        ("11 properties", with_index(many_properties(11)), false),
        (
            "no property",
            with_index(json!({ "properties": [] })),
            false,
        ),
        (
            "a property name of 255 bytes",
            with_index(json!({ "properties": [{ letters(255): "asc" }] })),
            true,
        ),
        (
            "a property name of 256 bytes",
            with_index(json!({ "properties": [{ letters(256): "asc" }] })),
            false,
        ),
        (
            "a property name of 128 characters and 256 bytes",
            with_index(json!({ "properties": [{ "é".repeat(128): "asc" }] })),
            false,
        ),
        (
            "summable a word",
            with_index(json!({ "summable": "label" })),
            true,
        ),
        (
            "summable not a word",
            with_index(json!({ "summable": "a.b" })),
            false,
        ),
        (
            "averageable of 65 letters",
            with_index(json!({ "averageable": letters(65) })),
            false,
        ),
    ]);
}

#[test]
fn should_hold_contested_and_ranged_indexes_to_their_values() {
    let contested =
        |contested: JsonValue| with_index(json!({ "unique": true, "contested": contested }));
    let field_match = |field: &str, pattern: &str| json!({ "resolution": 0, "fieldMatches": [{ "field": field, "regexPattern": pattern }] });
    let time_range = |range: JsonValue| {
        with_index(
            json!({ "timeRange": merged(json!({ "on": "$createdAt", "range": 60, "step": 60 }), range) }),
        )
    };
    judged(vec![
        (
            "a contest",
            contested(field_match("label", &letters(256))),
            true,
        ),
        (
            "a contest pattern of 257 characters",
            contested(field_match("label", &letters(257))),
            false,
        ),
        (
            "a contest field that is empty",
            contested(field_match("", "a")),
            false,
        ),
        (
            "a contest of no field match",
            contested(json!({ "resolution": 0, "fieldMatches": [] })),
            false,
        ),
        (
            "a contest description",
            contested(json!({ "resolution": 1, "description": letters(256) })),
            true,
        ),
        (
            "an empty contest description",
            contested(json!({ "resolution": 1, "description": "" })),
            false,
        ),
        (
            "a time range",
            time_range(json!({ "ttl": 1, "phase": 0 })),
            true,
        ),
        (
            "a time range of no length",
            time_range(json!({ "range": 0 })),
            false,
        ),
        (
            "a time range of no step",
            time_range(json!({ "step": 0 })),
            false,
        ),
        (
            "a time range kept no time",
            time_range(json!({ "ttl": 0 })),
            false,
        ),
        (
            "a time range on an empty name",
            time_range(json!({ "on": "" })),
            false,
        ),
        (
            "a time range on 257 characters",
            time_range(json!({ "on": letters(257) })),
            false,
        ),
        (
            "an integer range of no length",
            with_index(json!({ "integerRange": { "on": "label", "range": 0, "step": 1 } })),
            false,
        ),
        (
            "an integer range of no step",
            with_index(json!({ "integerRange": { "on": "label", "range": 1, "step": 0 } })),
            false,
        ),
        (
            "an integer range on an empty name",
            with_index(json!({ "integerRange": { "on": "", "range": 1, "step": 1 } })),
            false,
        ),
        (
            "an integer range on 257 characters",
            with_index(json!({ "integerRange": { "on": letters(257), "range": 1, "step": 1 } })),
            false,
        ),
        (
            "an integer range",
            with_index(json!({ "integerRange": { "on": "label", "range": 1, "step": 1 } })),
            true,
        ),
    ]);
}

#[test]
fn should_hold_index_name_lists_to_their_counts() {
    let names = |count: usize| (0..count).map(|n| format!("p{n}")).collect::<Vec<_>>();
    judged(vec![
        (
            "a terminal",
            with_index(json!({ "terminal": letters(256) })),
            true,
        ),
        (
            "an empty terminal",
            with_index(json!({ "terminal": "" })),
            false,
        ),
        (
            "a terminal of 257 characters",
            with_index(json!({ "terminal": letters(257) })),
            false,
        ),
        (
            "a terminal of 10 names",
            with_index(json!({ "terminal": names(10) })),
            true,
        ),
        (
            "a terminal of 11 names",
            with_index(json!({ "terminal": names(11) })),
            false,
        ),
        (
            "a terminal of no name",
            with_index(json!({ "terminal": [] })),
            false,
        ),
        (
            "a terminal naming one twice",
            with_index(json!({ "terminal": ["a", "a"] })),
            false,
        ),
        (
            "skipIfAbsent",
            with_index(json!({ "skipIfAbsent": true })),
            true,
        ),
        (
            "skipIfAbsent of names",
            with_index(json!({ "skipIfAbsent": ["label"] })),
            true,
        ),
        (
            "skipIfAbsent of no name",
            with_index(json!({ "skipIfAbsent": [] })),
            false,
        ),
        (
            "skipIfAbsent of an empty name",
            with_index(json!({ "skipIfAbsent": [""] })),
            false,
        ),
        (
            "a ranking at one level",
            with_index(json!({ "rangeCountable": true, "rankedCountable": { "at": "label" } })),
            true,
        ),
        (
            "a ranking at no level",
            with_index(json!({ "rangeCountable": true, "rankedCountable": { "at": [] } })),
            false,
        ),
        (
            "a ranking at a level twice",
            with_index(json!({ "rangeCountable": true, "rankedCountable": { "at": ["a", "a"] } })),
            false,
        ),
        (
            "a ranking at an empty level",
            with_index(json!({ "rangeCountable": true, "rankedCountable": { "at": "" } })),
            false,
        ),
        (
            "a ranking at 11 levels",
            with_index(json!({ "rangeCountable": true, "rankedCountable": { "at": names(11) } })),
            false,
        ),
    ]);
}

#[test]
fn should_hold_index_aggregates_and_rankings_to_what_they_need() {
    judged(vec![
        (
            "rangeAverageable with averageable",
            with_index(json!({ "averageable": "label", "rangeAverageable": true })),
            true,
        ),
        (
            "rangeAverageable alone",
            with_index(json!({ "rangeAverageable": true })),
            false,
        ),
        (
            "rangeSummable alone",
            with_index(json!({ "rangeSummable": true })),
            false,
        ),
        (
            "rangeSummable with summable",
            with_index(json!({ "summable": "label", "rangeSummable": true })),
            true,
        ),
        (
            "rangeSummable with averageable",
            with_index(json!({ "averageable": "label", "rangeSummable": true })),
            true,
        ),
        (
            "rankedCountable alone",
            with_index(json!({ "rankedCountable": true })),
            false,
        ),
        (
            "rankedCountable false alone",
            with_index(json!({ "rankedCountable": false })),
            true,
        ),
        (
            "rankedCountable with rangeCountable",
            with_index(json!({ "rankedCountable": true, "rangeCountable": true })),
            true,
        ),
        (
            "rankedSummable alone",
            with_index(json!({ "summable": "label", "rankedSummable": true })),
            false,
        ),
        (
            "rankedSummable with rangeSummable",
            with_index(
                json!({ "summable": "label", "rangeSummable": true, "rankedSummable": true }),
            ),
            true,
        ),
        (
            "rankedAverageable alone",
            with_index(json!({ "averageable": "label", "rankedAverageable": true })),
            false,
        ),
        (
            "rankedAverageable with rangeCountable and rangeSummable",
            with_index(json!({
                "summable": "label", "rangeSummable": true, "rangeCountable": true,
                "rankedAverageable": true,
            })),
            true,
        ),
        (
            "rankedSummable at levels without summableOffCountIndex",
            with_index(json!({
                "summable": "label", "rangeSummable": true, "rankedSummable": { "at": "label" },
            })),
            false,
        ),
        (
            "summableOffCountIndex",
            with_index(json!({ "summableOffCountIndex": letters(32), "rangeSummable": true })),
            true,
        ),
        (
            "summableOffCountIndex of 33 characters",
            with_index(json!({ "summableOffCountIndex": letters(33), "rangeSummable": true })),
            false,
        ),
        (
            "summableOffCountIndex without rangeSummable",
            with_index(json!({ "summableOffCountIndex": "a" })),
            false,
        ),
        (
            "summableOffCountIndex with rangeSummable false",
            with_index(
                json!({ "summableOffCountIndex": "a", "rangeSummable": false, "summable": "label" }),
            ),
            false,
        ),
        (
            "summableOffCountIndex with summable",
            with_index(
                json!({ "summableOffCountIndex": "a", "rangeSummable": true, "summable": "label" }),
            ),
            false,
        ),
        (
            "summableOffCountIndex with averageable",
            with_index(
                json!({ "summableOffCountIndex": "a", "rangeSummable": true, "averageable": "label" }),
            ),
            false,
        ),
        (
            "summableOffCountIndex with a terminal",
            with_index(
                json!({ "summableOffCountIndex": "a", "rangeSummable": true, "terminal": "label" }),
            ),
            false,
        ),
    ]);
}

#[test]
fn should_hold_a_reference_to_its_keywords_and_their_placement() {
    let base58 = "4EfA9Jrvv3nnCFdSf7fad59851iiTRZ6Wcu6YVJ4iSeF";
    judged(vec![
        (
            "an identity",
            with_reference(json!({ "type": "identity" })),
            true,
        ),
        (
            "no type",
            with_reference(json!({ "findBy": { "a": "." } })),
            false,
        ),
        (
            "a contract",
            with_reference(json!({ "type": "contract" })),
            true,
        ),
        (
            "a contract id of 44 characters",
            with_reference(
                json!({ "type": "permanentDocument", "contractId": base58, "documentType": "a" }),
            ),
            true,
        ),
        (
            "a contract id of 31 characters",
            with_reference(
                json!({ "type": "permanentDocument", "contractId": letters(31), "documentType": "a" }),
            ),
            false,
        ),
        (
            "a contract id with a 0",
            with_reference(
                json!({ "type": "permanentDocument", "contractId": format!("0{}", &base58[1..]), "documentType": "a" }),
            ),
            false,
        ),
        (
            "a document type of 64 letters",
            with_reference(json!({ "type": "permanentDocument", "documentType": letters(64) })),
            true,
        ),
        (
            "a document type of 65 letters",
            with_reference(json!({ "type": "permanentDocument", "documentType": letters(65) })),
            false,
        ),
        (
            "a document without its type",
            with_reference(json!({ "type": "permanentDocument" })),
            false,
        ),
        (
            "an identity in a document type",
            with_reference(json!({ "type": "identity", "documentType": "a" })),
            false,
        ),
        (
            "a moderated document found by a lookup",
            with_reference(
                json!({ "type": "moderatedDocument", "documentType": "a", "findBy": { "a": "." } }),
            ),
            false,
        ),
        (
            "a consumed deletable document",
            with_reference(
                json!({ "type": "deletableDocument", "documentType": "a", "findBy": { "a": "." }, "consume": true }),
            ),
            true,
        ),
        (
            "a consumed permanent document",
            with_reference(
                json!({ "type": "permanentDocument", "documentType": "a", "findBy": { "a": "." }, "consume": true }),
            ),
            false,
        ),
        (
            "a consumed document not found by a lookup",
            with_reference(
                json!({ "type": "deletableDocument", "documentType": "a", "consume": true }),
            ),
            false,
        ),
        (
            "a list of a permanent document",
            with_reference(
                json!({ "type": "permanentDocument", "documentType": "a", "findBy": { "$id": "." }, "inList": "members" }),
            ),
            true,
        ),
        (
            "a list of a deletable document",
            with_reference(
                json!({ "type": "deletableDocument", "documentType": "a", "findBy": { "$id": "." }, "inList": "members" }),
            ),
            false,
        ),
        (
            "a list of a document found by more than its id",
            with_reference(
                json!({ "type": "permanentDocument", "documentType": "a", "findBy": { "$id": ".", "b": "." }, "inList": "members" }),
            ),
            false,
        ),
        (
            "a document found by its id outside a list",
            with_reference(
                json!({ "type": "permanentDocument", "documentType": "a", "findBy": { "$id": "." } }),
            ),
            false,
        ),
        (
            "a list beside constraints",
            with_reference(
                json!({ "type": "permanentDocument", "documentType": "a", "findBy": { "$id": "." }, "inList": "m", "constraints": { "minimumAgeBlocks": 1 } }),
            ),
            false,
        ),
        (
            "a reference of no keyword",
            with_reference(json!({})),
            false,
        ),
        (
            "kinds listed alone",
            with_reference(json!({ "type": ["permanentDocument", "moderatedDocument"] })),
            false,
        ),
        (
            "an identity in a contract",
            with_reference(json!({ "type": "identity", "contractId": base58 })),
            false,
        ),
        (
            "an identity found by a lookup",
            with_reference(json!({ "type": "identity", "findBy": { "a": "." } })),
            false,
        ),
        (
            "an identity with conditions",
            with_reference(json!({ "type": "identity", "where": { "a": "$ownerId" } })),
            false,
        ),
        (
            "a list of a document not found by a lookup",
            with_reference(
                json!({ "type": "permanentDocument", "documentType": "a", "inList": "m" }),
            ),
            false,
        ),
        (
            "a list of a document found by another property",
            with_reference(
                json!({ "type": "permanentDocument", "documentType": "a", "findBy": { "a": "." }, "inList": "m" }),
            ),
            false,
        ),
        (
            "contract requirements on a token",
            with_reference(
                json!({ "type": "token", "contractRequirements": { "readonly": true } }),
            ),
            false,
        ),
        (
            "no contract requirement",
            with_reference(json!({ "type": "contract", "contractRequirements": {} })),
            false,
        ),
        (
            "a contract at least 1 second old",
            with_reference(
                json!({ "type": "contract", "contractRequirements": { "minimumAgeSeconds": 1 } }),
            ),
            true,
        ),
        (
            "a contract at least 0 seconds old",
            with_reference(
                json!({ "type": "contract", "contractRequirements": { "minimumSecondsSinceUpdate": 0 } }),
            ),
            false,
        ),
    ]);
}

#[test]
fn should_hold_a_key_reference_to_one_way_of_naming_the_identity() {
    let key = |reference: JsonValue| {
        with_property(
            "key",
            json!({ "type": "u32", "minimum": 0, "maximum": u32::MAX, "position": 1, "refersTo": reference }),
        )
    };
    judged(vec![
        (
            "a key of the owner",
            key(json!({ "type": "identityPublicKey", "identityProperty": "$ownerId" })),
            true,
        ),
        (
            "a key of the creator",
            key(json!({ "type": "identityPublicKey", "identityProperty": "$creatorId" })),
            true,
        ),
        (
            "a key of another system value",
            key(json!({ "type": "identityPublicKey", "identityProperty": "$id" })),
            false,
        ),
        (
            "a key of a path",
            key(json!({ "type": "identityPublicKey", "identityProperty": path_of(256) })),
            true,
        ),
        (
            "a key of a path of 257 characters",
            key(json!({ "type": "identityPublicKey", "identityProperty": path_of(257) })),
            false,
        ),
        (
            "a key whose bounds are whole floats",
            with_property(
                "key",
                json!({ "type": "u32", "minimum": 0.0, "maximum": 4294967295.0, "position": 1,
                    "refersTo": { "type": "identityPublicKey", "identityProperty": "$ownerId" } }),
            ),
            true,
        ),
        (
            // A bound of a property that names its integer type is a whole number of the type
            "a key whose minimum is within epsilon of zero",
            with_property(
                "key",
                json!({ "type": "u32", "minimum": 1e-300, "maximum": u32::MAX, "position": 1,
                    "refersTo": { "type": "identityPublicKey", "identityProperty": "$ownerId" } }),
            ),
            false,
        ),
        (
            "a key of a higher minimum",
            with_property(
                "key",
                json!({ "type": "u32", "minimum": 1, "maximum": u32::MAX, "position": 1,
                    "refersTo": { "type": "identityPublicKey", "identityProperty": "$ownerId" } }),
            ),
            false,
        ),
        (
            "a key held as a number",
            with_property(
                "key",
                json!({ "type": "number", "minimum": 0, "maximum": u32::MAX, "position": 1,
                    "refersTo": { "type": "identityPublicKey", "identityProperty": "$ownerId" } }),
            ),
            false,
        ),
        (
            "an identity named by an identityProperty",
            with_property(
                "key",
                json!({ "type": "u32", "minimum": 0, "maximum": u32::MAX, "position": 1,
                    "refersTo": { "type": "identity", "identityProperty": "$ownerId" } }),
            ),
            false,
        ),
        (
            "a key of a narrower range",
            with_property(
                "key",
                json!({ "type": "u32", "minimum": 0, "maximum": u32::MAX - 1, "position": 1,
                    "refersTo": { "type": "identityPublicKey", "identityProperty": "$ownerId" } }),
            ),
            false,
        ),
        (
            "a key named by its id",
            with_reference(json!({ "type": "identityPublicKey", "keyIdProperty": "k" })),
            true,
        ),
        (
            "a key named by its id of a path of 257 characters",
            with_reference(json!({ "type": "identityPublicKey", "keyIdProperty": path_of(257) })),
            false,
        ),
        (
            "a key named both ways",
            key(
                json!({ "type": "identityPublicKey", "identityProperty": "$ownerId", "keyIdProperty": "k" }),
            ),
            false,
        ),
        (
            "a key named no way",
            with_reference(json!({ "type": "identityPublicKey" })),
            false,
        ),
        (
            "key requirements",
            with_reference(
                json!({ "type": "identityPublicKey", "keyIdProperty": "k", "keyRequirements": { "boundTo": "label" } }),
            ),
            true,
        ),
        (
            "no key requirement",
            with_reference(
                json!({ "type": "identityPublicKey", "keyIdProperty": "k", "keyRequirements": {} }),
            ),
            false,
        ),
        (
            "a key bound to what is not a word",
            with_reference(
                json!({ "type": "identityPublicKey", "keyIdProperty": "k", "keyRequirements": { "boundTo": "a.b" } }),
            ),
            false,
        ),
        (
            "key requirements on an identity",
            with_reference(
                json!({ "type": "identity", "keyRequirements": { "purpose": "authentication" } }),
            ),
            false,
        ),
        (
            "a key id on an identity",
            with_reference(json!({ "type": "identity", "keyIdProperty": "k" })),
            false,
        ),
    ]);
}

#[test]
fn should_hold_lookups_and_conditions_to_their_grammar() {
    let found = |find_by: JsonValue| {
        with_reference(
            json!({ "type": "permanentDocument", "documentType": "a", "findBy": find_by }),
        )
    };
    let filtered = |conditions: JsonValue| {
        with_reference(
            json!({ "type": "permanentDocument", "documentType": "a", "findBy": { "a": "." }, "where": conditions }),
        )
    };
    let hashed = |params: JsonValue| {
        found(json!({ "a": { "function": "sys.hash.sha256d", "params": params } }))
    };
    judged(vec![
        ("a lookup by the value", found(json!({ "a": "." })), true),
        ("a lookup by no property", found(json!({})), false),
        (
            "a lookup by 10 properties",
            found(entries(10, "p", |_| json!("$ownerId"))),
            true,
        ),
        (
            "a lookup by 11 properties",
            found(entries(11, "p", |_| json!("$ownerId"))),
            false,
        ),
        (
            "a lookup property of 256 characters",
            found(json!({ letters(256): "." })),
            true,
        ),
        (
            "a lookup property of 257 characters",
            found(json!({ letters(257): "." })),
            false,
        ),
        (
            "a lookup from a path",
            found(json!({ "a": path_of(256) })),
            true,
        ),
        (
            "a lookup from a path of 257 characters",
            found(json!({ "a": path_of(257) })),
            false,
        ),
        (
            "a lookup from what is not a path",
            found(json!({ "a": "a-b" })),
            false,
        ),
        (
            "a hashed lookup",
            hashed(json!([".", "$ownerId", { "const": letters(64) }])),
            true,
        ),
        ("a hashed lookup of nothing", hashed(json!([])), false),
        (
            "a hashed lookup of 17 parameters",
            hashed(json!(vec!["."; 17])),
            false,
        ),
        (
            "a hashed lookup of a constant of 65 characters",
            hashed(json!([{ "const": letters(65) }])),
            false,
        ),
        (
            "a hashed lookup of an empty constant",
            hashed(json!([{ "const": "" }])),
            false,
        ),
        (
            "a hashed lookup of what is not a path",
            hashed(json!(["$id"])),
            false,
        ),
        (
            "a condition on the owner",
            filtered(json!({ "$ownerId": "$ownerId" })),
            true,
        ),
        ("no condition", filtered(json!({})), false),
        (
            "a condition on a system value",
            filtered(json!({ "$foo": "$ownerId" })),
            false,
        ),
        (
            "a condition on a path of 257 characters",
            filtered(json!({ path_of(257): "$ownerId" })),
            false,
        ),
        (
            "a condition equal to what is not a path",
            filtered(json!({ "a": "a-b" })),
            false,
        ),
        (
            "a condition among integers",
            filtered(json!({ "a": { "in": [1, 2] } })),
            true,
        ),
        (
            "a condition among mixed values",
            filtered(json!({ "a": { "in": [1, "b"] } })),
            false,
        ),
        (
            "a condition among one value",
            filtered(json!({ "a": { "in": [1] } })),
            false,
        ),
        (
            "a condition among a value twice",
            filtered(json!({ "a": { "in": [1, 1.0] } })),
            false,
        ),
        (
            "a condition among 30 values",
            filtered(json!({ "a": { "in": (0..30).collect::<Vec<_>>() } })),
            true,
        ),
        (
            "a condition among 31 values",
            filtered(json!({ "a": { "in": (0..31).collect::<Vec<_>>() } })),
            false,
        ),
        (
            "a condition after a timestamp",
            filtered(json!({ "a": { "greaterThan": "$createdAt" } })),
            true,
        ),
        (
            "a condition after a system value",
            filtered(json!({ "a": { "lessThan": "$revision" } })),
            false,
        ),
        (
            "a condition after a constant",
            filtered(json!({ "a": { "lessThanOrEqual": { "const": -5 } } })),
            true,
        ),
        (
            "a condition other than the owner",
            filtered(json!({ "a": { "notEqual": "$ownerId" } })),
            true,
        ),
        (
            "a condition other than a system value",
            filtered(json!({ "a": { "notEqual": "$id" } })),
            false,
        ),
        (
            "a condition holding the owner",
            filtered(json!({ "a": { "contains": "$ownerId" } })),
            true,
        ),
        (
            "a condition holding nothing",
            filtered(json!({ "a": { "contains": "" } })),
            false,
        ),
        (
            "a condition holding all of the owner",
            filtered(json!({ "a": { "containsAll": "$ownerId" } })),
            false,
        ),
        (
            "a condition holding all of a path",
            filtered(json!({ "a": { "containsAll": "tags" } })),
            true,
        ),
    ]);
}

#[test]
fn should_hold_lookup_constraints_to_their_grammar() {
    let constrained = |constraints: JsonValue| {
        with_reference(
            json!({ "type": "deletableDocument", "documentType": "a", "findBy": { "a": "." }, "constraints": constraints }),
        )
    };
    let chosen = |among: &str, valid_when: &str, by: JsonValue| {
        constrained(json!({ "chooseFirst": {
            "among": among,
            "validWhen": { valid_when: { "function": "sys.hash.sha256d", "params": ["."] } },
            "by": by,
        } }))
    };
    judged(vec![
        (
            "a block age",
            constrained(json!({ "minimumAgeBlocks": 1 })),
            true,
        ),
        (
            "a block age of 0",
            constrained(json!({ "minimumAgeBlocks": 0 })),
            false,
        ),
        ("no constraint", constrained(json!({})), false),
        (
            "a first choice",
            chosen("a", "b", json!(["$createdAt", { "c": "desc" }])),
            true,
        ),
        (
            "a first choice among what is not a path",
            chosen("a-b", "b", json!(["c"])),
            false,
        ),
        (
            "a first choice valid on what is not a path",
            chosen("a", "b-c", json!(["c"])),
            false,
        ),
        (
            "a first choice by nothing",
            chosen("a", "b", json!([])),
            false,
        ),
        (
            "a first choice by 10 steps",
            chosen("a", "b", json!(vec!["c"; 10])),
            true,
        ),
        (
            "a first choice by 11 steps",
            chosen("a", "b", json!(vec!["c"; 11])),
            false,
        ),
        (
            "a first choice by an empty name",
            chosen("a", "b", json!([""])),
            false,
        ),
        (
            "a first choice by a directed empty name",
            chosen("a", "b", json!([{ "": "asc" }])),
            false,
        ),
        (
            "a first choice valid on a function of nothing",
            constrained(json!({ "chooseFirst": {
                "among": "a",
                "validWhen": { "b": { "function": "sys.hash.sha256d", "params": [] } },
                "by": ["c"],
            } })),
            false,
        ),
        (
            "a first choice by 256 characters",
            chosen("a", "b", json!([letters(256)])),
            true,
        ),
        (
            "a first choice of a permanent document",
            with_reference(
                json!({ "type": "permanentDocument", "documentType": "a", "findBy": { "a": "." }, "constraints": { "chooseFirst": {
                "among": "a",
                "validWhen": { "b": { "function": "sys.hash.sha256d", "params": ["."] } },
                "by": ["c"],
            } } }),
            ),
            false,
        ),
    ]);
}

#[test]
fn should_hold_combined_references_to_their_operands() {
    let combined =
        |combinator: &str, operands: JsonValue| with_reference(json!({ combinator: operands }));
    let identity = json!({ "type": "identity" });
    let document = json!({ "type": "permanentDocument", "documentType": "a" });
    judged(vec![
        (
            "any of two",
            combined("anyOf", json!([identity, document])),
            true,
        ),
        (
            "all of two",
            combined("allOf", json!([identity, document])),
            true,
        ),
        ("any of one", combined("anyOf", json!([identity])), false),
        (
            "any of one twice",
            combined("anyOf", json!([identity, identity])),
            false,
        ),
        (
            "any of two beside a type",
            with_reference(json!({ "type": "identity", "anyOf": [identity, document] })),
            false,
        ),
        (
            "any of a token",
            combined("anyOf", json!([identity, { "type": "token" }])),
            false,
        ),
        (
            "any of a deletable document not found by a lookup",
            combined(
                "anyOf",
                json!([identity, { "type": "deletableDocument", "documentType": "a" }]),
            ),
            false,
        ),
        (
            "any of a deletable document found by a lookup",
            combined(
                "anyOf",
                json!([identity, { "type": "deletableDocument", "documentType": "a", "findBy": { "a": "." } }]),
            ),
            true,
        ),
        (
            "any of an any of",
            combined(
                "anyOf",
                json!([identity, { "anyOf": [identity, document] }]),
            ),
            false,
        ),
        (
            "any of an all of",
            combined(
                "anyOf",
                json!([identity, { "allOf": [identity, document] }]),
            ),
            true,
        ),
        (
            "any of a document read from the referring document",
            combined(
                "anyOf",
                json!([identity, { "type": "permanentDocument", "contractId": "$self.c", "documentType": "$self.t" }]),
            ),
            false,
        ),
    ]);
}

#[test]
fn should_hold_a_target_read_from_the_referring_document_to_its_form() {
    let dynamic = |entries: JsonValue| {
        with_reference(merged(
            json!({ "type": "permanentDocument", "contractId": "$self.c", "documentType": "$self.t" }),
            entries,
        ))
    };
    judged(vec![
        (
            "a target read from the referring document",
            dynamic(json!({})),
            true,
        ),
        (
            "both kinds listed",
            dynamic(json!({ "type": ["permanentDocument", "moderatedDocument"] })),
            true,
        ),
        (
            "one kind listed",
            dynamic(json!({ "type": ["permanentDocument"] })),
            false,
        ),
        (
            "a kind listed twice",
            dynamic(json!({ "type": ["permanentDocument", "permanentDocument"] })),
            false,
        ),
        (
            "an identity listed",
            dynamic(json!({ "type": ["permanentDocument", "identity"] })),
            false,
        ),
        (
            "kinds listed for a target named in the schema",
            with_reference(
                json!({ "type": ["permanentDocument", "moderatedDocument"], "documentType": "a" }),
            ),
            false,
        ),
        (
            "without its document type",
            with_reference(json!({ "type": "permanentDocument", "contractId": "$self.c" })),
            false,
        ),
        (
            "a document type named in the schema",
            dynamic(json!({ "documentType": "a" })),
            false,
        ),
        (
            "with conditions",
            dynamic(json!({ "where": { "a": "$ownerId" } })),
            false,
        ),
        (
            "a deletable target",
            dynamic(json!({ "type": "deletableDocument" })),
            false,
        ),
        (
            "an empty property",
            dynamic(json!({ "contractId": "$self." })),
            false,
        ),
        (
            "a property of 64 letters",
            dynamic(json!({ "documentType": format!("$self.{}", letters(64)) })),
            true,
        ),
        (
            "a property of 65 letters",
            dynamic(json!({ "documentType": format!("$self.{}", letters(65)) })),
            false,
        ),
        (
            "a contract named in the schema",
            dynamic(json!({ "contractId": vec![1; 32] })),
            false,
        ),
        (
            "a contract named in base58",
            dynamic(json!({ "contractId": "4EfA9Jrvv3nnCFdSf7fad59851iiTRZ6Wcu6YVJ4iSeF" })),
            false,
        ),
        (
            "without a contract",
            with_reference(json!({ "type": "permanentDocument", "documentType": "$self.t" })),
            false,
        ),
        (
            "found by a lookup",
            dynamic(json!({ "findBy": { "a": "." } })),
            false,
        ),
        (
            "document type requirements",
            dynamic(
                json!({ "documentTypeRequirements": { "properties": { "slot": { "name": "$any", "type": "string" } } } }),
            ),
            true,
        ),
    ]);
}

#[test]
fn should_hold_document_type_requirements_to_their_grammar() {
    let required = |requirements: JsonValue| {
        with_reference(json!({
            "type": "permanentDocument",
            "contractId": "$self.c",
            "documentType": "$self.t",
            "documentTypeRequirements": requirements,
        }))
    };
    let slot = |entries: JsonValue| {
        required(
            json!({ "properties": { "s": merged(json!({ "name": "$any", "type": "string" }), entries), "u": { "name": "u", "type": "string" }, "v": { "name": "v", "type": "string" } } }),
        )
    };
    let when = |condition: JsonValue| slot(json!({ "when": condition }));
    let limit = usize::from(
        PlatformVersion::latest()
            .system_limits
            .max_document_type_requirement_condition_text_length,
    );
    let require = |require: JsonValue| {
        required(
            json!({ "properties": { "a": { "name": "a", "type": "string" }, "b": { "name": "b", "type": "string" }, "c": { "name": "c", "type": "string" } }, "require": require }),
        )
    };
    judged(vec![
        ("no slot", required(json!({ "properties": {} })), false),
        (
            "a slot name of 64 characters",
            required(json!({ "properties": { letters(64): { "name": "a", "type": "string" } } })),
            true,
        ),
        (
            "a slot name of 65 characters",
            required(json!({ "properties": { letters(65): { "name": "a", "type": "string" } } })),
            false,
        ),
        (
            "a property name of 65 characters",
            slot(json!({ "name": letters(65) })),
            false,
        ),
        ("an empty property name", slot(json!({ "name": "" })), false),
        (
            "a property read from the referring document",
            slot(json!({ "name": "$self.p" })),
            true,
        ),
        (
            "an empty property read from the referring document",
            slot(json!({ "name": "$self." })),
            false,
        ),
        ("maxBytes 1", slot(json!({ "maxBytes": 1 })), true),
        ("maxBytes 0", slot(json!({ "maxBytes": 0 })), false),
        (
            "distinct from a slot",
            slot(json!({ "distinctFrom": "u" })),
            true,
        ),
        (
            "distinct from what is not a word",
            slot(json!({ "distinctFrom": "a-b" })),
            false,
        ),
        (
            "distinct from no slot",
            slot(json!({ "distinctFrom": [] })),
            false,
        ),
        (
            "distinct from a slot twice",
            slot(json!({ "distinctFrom": ["u", "u"] })),
            false,
        ),
        (
            "distinct from what is not a word in a list",
            slot(json!({ "distinctFrom": ["u", "a-b"] })),
            false,
        ),
        (
            "a list holding an empty constant",
            when(json!({ "contains": ["$moderatorAbilities.changeFields", { "const": "" }] })),
            false,
        ),
        (
            "distinct from two slots",
            slot(json!({ "distinctFrom": ["u", "v"] })),
            true,
        ),
        ("require one", require(json!("a")), true),
        ("require what is not a word", require(json!("a-b")), false),
        (
            "require any of two",
            require(json!({ "anyOf": ["a", "b"] })),
            true,
        ),
        (
            "require any of one",
            require(json!({ "anyOf": ["a"] })),
            false,
        ),
        (
            "require any of what is not a word",
            require(json!({ "anyOf": ["a", "b-c"] })),
            false,
        ),
        (
            "require any of one twice",
            require(json!({ "anyOf": ["a", "a"] })),
            false,
        ),
        (
            "require any of all of two",
            require(json!({ "anyOf": ["a", { "allOf": ["b", "c"] }] })),
            true,
        ),
        (
            "require any of any of two",
            require(json!({ "anyOf": ["a", { "anyOf": ["b", "c"] }] })),
            false,
        ),
        (
            "require combinations three deep",
            require(json!({ "anyOf": ["a", { "allOf": ["b", { "anyOf": ["a", "c"] }] }] })),
            false,
        ),
        (
            "a condition on the kind",
            when(json!({ "equal": ["$kind", { "const": "permanentDocument" }] })),
            true,
        ),
        (
            "a condition on an empty constant",
            when(json!({ "equal": ["$kind", { "const": "" }] })),
            false,
        ),
        (
            "a condition on a constant at the limit",
            when(json!({ "notEqual": ["$property", { "const": letters(limit) }] })),
            true,
        ),
        (
            "a condition on a constant past the limit",
            when(json!({ "notEqual": ["$property", { "const": letters(limit + 1) }] })),
            false,
        ),
        (
            "a condition among two",
            when(json!({ "in": ["$kind", ["a", "b"]] })),
            true,
        ),
        (
            "a condition among one",
            when(json!({ "in": ["$kind", ["a"]] })),
            false,
        ),
        (
            "a condition among one twice",
            when(json!({ "notIn": ["$kind", ["a", "a"]] })),
            false,
        ),
        (
            "a condition among an empty text",
            when(json!({ "in": ["$kind", ["a", ""]] })),
            false,
        ),
        (
            "a list holding the property",
            when(json!({ "contains": ["$moderatorAbilities.changeFields", "$property"] })),
            true,
        ),
        (
            "a list holding the kind",
            when(json!({ "contains": ["$moderatorAbilities.changeFields", "$kind"] })),
            false,
        ),
        (
            "a negated negation",
            when(json!({ "not": { "not": { "present": "$moderatorAbilities.deleteWithin" } } })),
            false,
        ),
        (
            "a negated notIn",
            when(json!({ "not": { "notIn": ["$kind", ["a", "b"]] } })),
            false,
        ),
        (
            "a negated in",
            when(json!({ "not": { "in": ["$kind", ["a", "b"]] } })),
            true,
        ),
        (
            "any of one condition",
            when(json!({ "anyOf": [{ "present": "$moderatorAbilities.deleteWithin" }] })),
            false,
        ),
        (
            "any of a condition twice",
            when(
                json!({ "anyOf": [{ "present": "$moderatorAbilities.deleteWithin" }, { "present": "$moderatorAbilities.deleteWithin" }] }),
            ),
            false,
        ),
        (
            "any of an any of",
            when(
                json!({ "anyOf": [{ "present": "$moderatorAbilities.deleteWithin" }, { "anyOf": [{ "absent": "$moderatorAbilities.deleteWithin" }, { "absent": "$moderatorAbilities.deleteSettled" }] }] }),
            ),
            false,
        ),
        (
            "an if then with a broken consequence",
            when(
                json!({ "ifThen": [{ "present": "$moderatorAbilities.deleteWithin" }, { "equal": ["$kind", { "const": "" }] }] }),
            ),
            false,
        ),
        (
            "a condition on the type as a whole",
            required(
                json!({ "properties": { "s": { "name": "$any", "type": "string" } }, "when": { "equal": ["$kind", { "const": "" }] } }),
            ),
            false,
        ),
    ]);
}

#[test]
fn should_hold_an_owner_reference_to_what_an_owner_is() {
    let owner = |keyword: &str, reference: JsonValue| with_keywords(json!({ keyword: reference }));
    judged(vec![
        (
            "an owner that is an identity",
            owner("ownerRefersTo", json!({ "type": "identity" })),
            true,
        ),
        (
            "an owner that is a token",
            owner("ownerRefersTo", json!({ "type": "token" })),
            false,
        ),
        (
            "a creator that is a contract",
            owner("creatorRefersTo", json!({ "type": "contract" })),
            false,
        ),
        (
            "an owner of a document found by a lookup",
            owner(
                "ownerRefersTo",
                json!({ "type": "permanentDocument", "documentType": "a", "findBy": { "$ownerId": "$ownerId" } }),
            ),
            true,
        ),
        (
            "an owner of a document not found by a lookup",
            owner(
                "creatorRefersTo",
                json!({ "type": "deletableDocument", "documentType": "a" }),
            ),
            false,
        ),
        (
            "an owner of a document read from the referring document",
            owner(
                "ownerRefersTo",
                json!({ "type": "permanentDocument", "contractId": "$self.c", "documentType": "$self.t" }),
            ),
            false,
        ),
        (
            "an owner any of two",
            owner(
                "ownerRefersTo",
                json!({ "anyOf": [{ "type": "identity" }, { "type": "permanentDocument", "documentType": "a", "findBy": { "a": "$ownerId" } }] }),
            ),
            true,
        ),
    ]);
}

#[test]
fn should_hold_the_rules_of_a_document_type_to_the_rule_language() {
    judged(vec![
        (
            "an equal",
            with_rule(json!({ "equal": ["label", 1] })),
            true,
        ),
        (
            "an equal of what is not a path",
            with_rule(json!({ "equal": ["a-b", 1] })),
            false,
        ),
        (
            "an equal of the stored version",
            with_rule(json!({ "equal": ["$old.label", "$revision"] })),
            true,
        ),
        (
            "an equal of the stored version twice",
            with_rule(json!({ "equal": ["$old.$old.label", 1] })),
            false,
        ),
        (
            "an equal of a timestamp",
            with_rule(json!({ "lessThan": ["$old.$createdAt", "$updatedAtBlockHeight"] })),
            true,
        ),
        (
            "an equal of another system value",
            with_rule(json!({ "greaterThan": ["$id", 1] })),
            false,
        ),
        (
            "starts with a whole float",
            with_rule(json!({ "startsWith": ["label", 3.0] })),
            true,
        ),
        (
            "in integers",
            with_rule(json!({ "in": ["count", [1, 2]] })),
            true,
        ),
        (
            "in texts",
            with_rule(json!({ "notIn": ["label", ["a", "b"]] })),
            true,
        ),
        (
            "in mixed values",
            with_rule(json!({ "in": ["count", [1, "a"]] })),
            false,
        ),
        (
            "in one value",
            with_rule(json!({ "in": ["count", [1]] })),
            false,
        ),
        (
            "in a value twice",
            with_rule(json!({ "in": ["count", [1, 1]] })),
            false,
        ),
        (
            "in 1 and 1.0",
            with_rule(json!({ "in": ["count", [1, 1.0]] })),
            false,
        ),
        (
            "in 1 and 1.0 in a long list, which tells them apart",
            with_rule(
                json!({ "in": ["count", (2..16).map(|n| json!(n)).chain([json!(1), json!(1.0)]).collect::<Vec<_>>()] }),
            ),
            true,
        ),
        (
            "contains",
            with_rule(json!({ "contains": ["tags", "label"] })),
            true,
        ),
        (
            "contains of what is not a path",
            with_rule(json!({ "contains": ["a-b", "label"] })),
            false,
        ),
        ("present", with_rule(json!({ "present": "label" })), true),
        (
            "absent of what is not a path",
            with_rule(json!({ "absent": "$foo" })),
            false,
        ),
        (
            "any of two",
            with_rule(json!({ "anyOf": [{ "present": "label" }, { "absent": "label" }] })),
            true,
        ),
        (
            "any of one",
            with_rule(json!({ "anyOf": [{ "present": "label" }] })),
            false,
        ),
        (
            "any of one twice",
            with_rule(json!({ "anyOf": [{ "present": "label" }, { "present": "label" }] })),
            false,
        ),
        (
            "all of rules differing in a whole float alone",
            with_rule(json!({ "allOf": [{ "equal": ["count", 1] }, { "equal": ["count", 1.0] }] })),
            false,
        ),
        (
            "any of an any of",
            with_rule(
                json!({ "anyOf": [{ "present": "label" }, { "anyOf": [{ "present": "other" }, { "absent": "other" }] }] }),
            ),
            false,
        ),
        (
            "any of a broken rule",
            with_rule(json!({ "anyOf": [{ "present": "label" }, { "present": "a-b" }] })),
            false,
        ),
        (
            "not in",
            with_rule(json!({ "not": { "in": ["count", [1, 2]] } })),
            true,
        ),
        (
            "not not in",
            with_rule(json!({ "not": { "notIn": ["count", [1, 2]] } })),
            false,
        ),
        (
            "not not",
            with_rule(json!({ "not": { "not": { "present": "label" } } })),
            false,
        ),
        (
            "if then else with a broken alternative",
            with_rule(
                json!({ "ifThenElse": [{ "present": "label" }, { "present": "label" }, { "present": "$x" }] }),
            ),
            false,
        ),
        (
            "if then with a broken condition",
            with_rule(json!({ "ifThen": [{ "present": "a-b" }, { "present": "label" }] })),
            false,
        ),
    ]);
}

#[test]
fn should_hold_the_operations_of_a_rule_to_the_rule_language() {
    let equal = |operation: JsonValue| with_rule(json!({ "equal": [operation, 1] }));
    judged(vec![
        ("a sum of two", equal(json!({ "add": ["count", 1] })), true),
        ("a sum of one", equal(json!({ "add": ["count"] })), false),
        (
            "a product of a broken operand",
            equal(json!({ "multiply": ["count", "a-b"] })),
            false,
        ),
        ("a minimum of one", equal(json!({ "min": [1] })), false),
        (
            "a difference of a broken operand",
            equal(json!({ "subtract": ["count", "$x"] })),
            false,
        ),
        (
            "an absolute value of a broken operand",
            equal(json!({ "abs": "$x" })),
            false,
        ),
        (
            "a referenced value",
            equal(json!({ "referenced": ["target", "$creatorId"] })),
            true,
        ),
        (
            "a referenced timestamp",
            equal(json!({ "referenced": ["target", "$updatedAtCoreBlockHeight"] })),
            true,
        ),
        (
            "a referenced value through what is not a path",
            equal(json!({ "referenced": ["a-b", "x"] })),
            false,
        ),
        (
            "a referenced system value",
            equal(json!({ "referenced": ["target", "$revision"] })),
            false,
        ),
        (
            "a length of a referenced value",
            equal(json!({ "length": { "referenced": ["target", "label"] } })),
            true,
        ),
        (
            "a length of a broken referenced value",
            equal(json!({ "length": { "referenced": ["target", "a-b"] } })),
            false,
        ),
        (
            "a default",
            equal(json!({ "ifAbsent": ["count", 0] })),
            true,
        ),
        (
            "a default of a broken path",
            equal(json!({ "ifAbsent": ["a-b", 0] })),
            false,
        ),
        (
            "a count of present",
            equal(json!({ "countPresent": ["label", "other"] })),
            true,
        ),
        (
            "a count of one present",
            equal(json!({ "countPresent": ["label"] })),
            false,
        ),
        (
            "a count of present twice",
            equal(json!({ "countPresent": ["label", "label"] })),
            false,
        ),
        (
            "a byte at 65535",
            equal(json!({ "byteAt": ["blob", 65535] })),
            true,
        ),
        (
            "a byte at 65536",
            equal(json!({ "byteAt": ["blob", 65536] })),
            false,
        ),
        (
            "a byte at -1",
            equal(json!({ "byteAt": ["blob", -1] })),
            false,
        ),
        (
            "a byte at 3.0",
            equal(json!({ "byteAt": ["blob", 3.0] })),
            true,
        ),
        (
            "a byte at 65536.0",
            equal(json!({ "byteAt": ["blob", 65536.0] })),
            false,
        ),
        (
            "a count of a type of 64 characters",
            equal(json!({ "countOf": [letters(64)] })),
            true,
        ),
        (
            "a count of a type of 65 characters",
            equal(json!({ "countOf": [letters(65)] })),
            false,
        ),
        (
            "a count of an empty type",
            equal(json!({ "countOf": [""] })),
            false,
        ),
        (
            "a count filtered",
            equal(
                json!({ "countOf": ["t", { "$ownerId": "$ownerId", "a": { "in": "tags" }, "b": { "const": "x" }, "c": 3 }] }),
            ),
            true,
        ),
        (
            "a count filtered by nothing",
            equal(json!({ "countOf": ["t", {}] })),
            false,
        ),
        (
            "a count filtered on what is not a path",
            equal(json!({ "countOf": ["t", { "a-b": 1 }] })),
            false,
        ),
        (
            "a count filtered to what is not a path",
            equal(json!({ "countOf": ["t", { "a": "$revision" }] })),
            false,
        ),
        (
            "a count filtered to the elements of what is not a path",
            equal(json!({ "countOf": ["t", { "a": { "in": "a-b" } }] })),
            false,
        ),
        ("a sum", equal(json!({ "sumOf": ["t", "amount"] })), true),
        (
            "a sum of what is not a path",
            equal(json!({ "sumOf": ["t", "a-b"] })),
            false,
        ),
        (
            "a sum of a type of 65 characters",
            equal(json!({ "sumOf": [letters(65), "amount"] })),
            false,
        ),
        (
            "a sum filtered on what is not a path",
            equal(json!({ "sumOf": ["t", "amount", { "a-b": 1 }] })),
            false,
        ),
        (
            "a sum filtered by nothing",
            equal(json!({ "sumOf": ["t", "amount", {}] })),
            false,
        ),
        (
            "a sum of a path of 300 characters",
            equal(json!({ "sumOf": ["t", path_of(300)] })),
            true,
        ),
    ]);
}

#[test]
fn should_ask_nothing_of_a_retraction_or_an_immutable_condition() {
    let broken = json!({ "equal": ["a-b", 1] });
    let mut retracted = rule_cases()["schema"].clone();
    retracted["retractedWhen"] = broken.clone();
    let mut immutable = rule_cases()["schema"].clone();
    immutable["immutable"] = json!(["label", { "property": "label", "when": broken }]);
    let mut deleted = rule_cases()["schema"].clone();
    deleted["deleteConstraints"] = json!({ "rule": broken });
    let mut unnamed = rule_cases()["schema"].clone();
    unnamed["deleteConstraints"] = json!({ "a-b": { "present": "label" } });
    let mut empty = rule_cases()["schema"].clone();
    empty["propertyConstraints"] = json!({});
    judged(vec![
        ("a broken rule of a retraction", retracted, true),
        ("a broken rule of an immutable entry", immutable, true),
        ("a broken rule of deletes", deleted, false),
        ("a rule named by what is not a word", unnamed, false),
        ("no rule", empty, false),
    ]);
}

/// Every document type the schema check's fixtures declare, and every rule of the rule
/// fixtures in each place a rule goes, judged both ways. A case that does not read as a
/// definition, or whose definition does not write a schema, is passed over.
#[test]
fn should_judge_every_fixture_of_the_schema_check_as_it_does() {
    let mut schemas: Vec<(String, JsonValue)> = vec![];
    for (file, fixtures) in [
        (
            "index",
            include_str!("../native_schema/index_keyword_cases.json"),
        ),
        (
            "reference",
            include_str!("../native_schema/reference_keyword_cases.json"),
        ),
    ] {
        let fixtures: Vec<JsonValue> =
            serde_json::from_str(fixtures).expect("expected the fixtures to parse");
        for (position, fixture) in fixtures.into_iter().enumerate() {
            schemas.push((format!("{file} {position}"), fixture["schema"].clone()));
        }
    }
    let ruled = rule_cases();
    for (position, rule) in ruled["rules"]
        .as_array()
        .expect("expected a list of rules")
        .iter()
        .enumerate()
    {
        let mut placed = |place: &str, change: &dyn Fn(&mut JsonValue)| {
            let mut schema = ruled["schema"].clone();
            change(&mut schema);
            schemas.push((format!("rule {position} {place}"), schema));
        };
        placed("of writes", &|schema| {
            schema["propertyConstraints"] = json!({ "rule": rule })
        });
        placed("of deletes", &|schema| {
            schema["deleteConstraints"] = json!({ "rule": rule })
        });
        placed("of a retraction", &|schema| {
            schema["retractedWhen"] = rule.clone()
        });
        placed("of an immutable entry", &|schema| {
            schema["immutable"] = json!([{ "property": "label", "when": rule }])
        });
    }

    let platform_version = PlatformVersion::latest();
    let (mut checked, mut refused, mut passed_over) = (0, 0, 0);
    let mut differences = vec![];
    for (what, schema) in schemas {
        let (schema, _) = naming_integer_types(schema, None);
        let Some(definition) =
            DocumentTypeDefinition::try_from_schema(&Value::from(schema), platform_version).ok()
        else {
            passed_over += 1;
            continue;
        };
        let Some((as_schema, as_definition)) = verdicts(&definition, None) else {
            passed_over += 1;
            continue;
        };
        checked += 1;
        if as_schema.is_err() && as_definition.is_err() {
            refused += 1;
        }
        if as_schema.is_ok() != as_definition.is_ok() {
            differences.push(format!(
                "{what}\n  as a schema: {as_schema:?}\n  as a definition: {as_definition:?}"
            ));
        }
    }
    eprintln!("fixtures: {checked} checked, {refused} refused by both, {passed_over} passed over");
    assert!(
        differences.is_empty(),
        "{} fixtures are judged differently:\n{}",
        differences.len(),
        differences.join("\n")
    );
    assert!(checked > 0 && refused > 0);
}

/// A `$ref` of a definition names one of the contract's definitions, wherever the property
/// holding it is. It is the one rule the schema check does not make of the schema a
/// definition writes back to, whose `$ref` only starts with `#`.
#[test]
fn should_refuse_a_ref_that_does_not_name_a_definition_of_the_contract() {
    let defs = json!({ "x": { "type": "string", "maxLength": 5 } });
    let judged = |schema: JsonValue, defs: &JsonValue| {
        let platform_version = PlatformVersion::latest();
        let definition =
            DocumentTypeDefinition::try_from_schema(&Value::from(schema), platform_version)
                .expect("expected the schema to read as a definition");
        let defs: BTreeMap<String, Value> = Value::from(defs.clone())
            .into_btree_string_map()
            .expect("expected the definitions to be an object");
        let definitions = SchemaDefinitions::try_from_schema_defs(&defs, platform_version)
            .expect("expected the definitions to read as definitions");
        verdicts(&definition, Some(&definitions))
            .expect("expected the definition to write a schema")
    };
    let referring =
        |reference: &str| with_property("meta", json!({ "$ref": reference, "position": 1 }));

    let (as_schema, as_definition) = judged(referring("#/$defs/x"), &defs);
    assert!(as_schema.is_ok() && as_definition.is_ok());

    for reference in [
        "#",
        "#/$defs/",
        "#/$defs/x/properties/y",
        "#/$defs/not a word",
        "#/properties/label",
        "#/properties/label/const",
        "#/indices/0",
        "#/propertyConstraints/short",
    ] {
        let (as_schema, as_definition) = judged(referring(reference), &defs);
        assert!(as_schema.is_ok(), "{reference}: {as_schema:?}");
        let error = as_definition.expect_err("expected the definition to be refused");
        let ProtocolError::ConsensusError(error) = error else {
            panic!("expected a consensus error for {reference}");
        };
        let ConsensusError::BasicError(BasicError::InvalidDocumentTypeDefinitionError(error)) =
            *error
        else {
            panic!("expected the definition error for {reference}");
        };
        assert_eq!(error.path(), "properties.meta.$ref", "{reference}");
    }

    // Wherever the property is: under an object's members, in what an array must contain,
    // and in a definition of the contract
    let places = [
        (
            with_property(
                "meta",
                json!({
                    "type": "object",
                    "properties": { "inner": { "$ref": "#/properties/label", "position": 0 } },
                    "additionalProperties": false,
                    "position": 1,
                }),
            ),
            defs.clone(),
            "properties.meta.properties.inner.$ref",
        ),
        (
            with_property(
                "meta",
                json!({
                    "type": "array",
                    "byteArray": true,
                    "maxItems": 8,
                    "contains": { "$ref": "#/properties/label" },
                    "position": 1,
                }),
            ),
            defs.clone(),
            "properties.meta.contains.$ref",
        ),
        (
            referring("#/$defs/x"),
            json!({ "x": { "$ref": "#/properties/label" } }),
            "$defs.x.$ref",
        ),
    ];
    for (schema, defs, path) in places {
        let (as_schema, as_definition) = judged(schema, &defs);
        assert!(as_schema.is_ok(), "{path}: {as_schema:?}");
        let error = as_definition
            .expect_err("expected the definition to be refused")
            .to_string();
        assert!(error.contains(&format!("`{path}`")), "{path}: {error}");
    }
}

/// The reference of `property` that reads the writer named `writer` where `place` says: `find`
/// as the `findBy` source, `hash` as a parameter of a hashed lookup, `equal` as the value of a
/// `where` equality, `not equal` and `contains` as their bound, `ordered` as the bound of a
/// `greaterThan`, and `keyed` as the key of a `where` entry.
fn reading_the_writer(place: &str, writer: &str) -> JsonValue {
    let lookup = |find_by: JsonValue, conditions: Option<JsonValue>| {
        let mut reference =
            json!({ "type": "permanentDocument", "documentType": "a", "findBy": find_by });
        if let Some(conditions) = conditions {
            reference["where"] = conditions;
        }
        with_reference(reference)
    };
    let by_value = || json!({ "a": "." });
    match place {
        "find" => lookup(json!({ "a": writer }), None),
        "hash" => lookup(
            json!({ "a": { "function": "sys.hash.sha256d", "params": [".", writer] } }),
            None,
        ),
        "equal" => lookup(by_value(), Some(json!({ "b": writer }))),
        "not equal" => lookup(by_value(), Some(json!({ "b": { "notEqual": writer } }))),
        "contains" => lookup(by_value(), Some(json!({ "b": { "contains": writer } }))),
        "ordered" => lookup(by_value(), Some(json!({ "b": { "greaterThan": writer } }))),
        "keyed" => lookup(by_value(), Some(json!({ writer: "$ownerId" }))),
        place => panic!("no reference reads the writer at {place}"),
    }
}

/// The document type with the `permissions` `rules`.
fn with_permissions(rules: JsonValue) -> JsonValue {
    with_keywords(json!({ "permissions": rules }))
}

/// A rule of `permissions` granting the owner a replace.
fn owner_replaces() -> JsonValue {
    json!({ "roles": "$owner", "actions": ["replace"] })
}

/// Generation 1 of the schema check, and this module's check of that generation, read neither
/// `permissions` nor the writer `$actorId`: the keyword is refused, and a reference naming the
/// actor is refused wherever it may name `$ownerId`. A definition is refused as the schema it
/// writes back to.
#[test]
fn should_refuse_permissions_and_the_actor_where_the_version_reads_neither() {
    let mut cases = vec![(
        "permissions",
        with_permissions(json!({ "edit": owner_replaces() })),
        false,
    )];
    for place in ["find", "hash", "equal", "not equal", "contains"] {
        cases.push((place, reading_the_writer(place, "$ownerId"), true));
        cases.push((place, reading_the_writer(place, "$actorId"), false));
    }
    judged(cases);
}

/// [`checked_both_ways`] at the latest protocol version, whose schema
/// check is generation 3 (`check_document_type_schema` 3) and whose references read the actor
/// (`apply_property_reference` 2): this module's check of that generation checks the
/// definition, and the schema check of that generation the schema it writes back to.
fn checked_both_ways_admitting_permissions(schema: JsonValue) -> Verdict {
    let platform_version = PlatformVersion::latest();
    let definition =
        DocumentTypeDefinition::try_from_schema(&Value::from(schema), platform_version)
            .expect("expected the schema to read as a definition");
    let written = definition
        .to_schema(platform_version)
        .expect("expected the definition to write a schema");
    let root = DocumentType::enrich_with_base_schema(written, None, platform_version)
        .expect("expected the schema to enrich");
    let as_schema =
        native_schema::check_document_type_schema_admitting_permissions(&root, platform_version);
    let DocumentTypeDefinition::V0(definition) = &definition;
    let as_definition = check_document_type_definition_admitting_permissions(
        NAME,
        definition,
        None,
        platform_version,
    );
    assert_eq!(
        as_schema.is_ok(),
        as_definition.is_ok(),
        "the definition and the schema it writes back to are judged differently\n\
         as a schema: {as_schema:?}\nas a definition: {as_definition:?}"
    );
    as_definition
}

/// Where the version reads both, a definition may declare `permissions`, each rule named by a
/// word as the schema check of generation 3 names it, and a reference may name the writer
/// `$actorId` wherever it may name `$ownerId`, and nowhere else: not as a bound a `where`
/// orders by, nor as the key of a `where` entry. A definition is refused as the schema it
/// writes back to.
#[test]
fn should_hold_permissions_and_actor_reads_to_the_schema_check_admitting_them() {
    let mut cases = vec![
        (
            "a rule named by a word",
            with_permissions(json!({ "owner_edits": owner_replaces() })),
            true,
        ),
        (
            "a rule named by 64 characters",
            with_permissions(json!({ letters(64): owner_replaces() })),
            true,
        ),
        (
            "a rule named by 65 characters",
            with_permissions(json!({ letters(65): owner_replaces() })),
            false,
        ),
        (
            "a rule named by what is not a word",
            with_permissions(json!({ "owner-edits": owner_replaces() })),
            false,
        ),
        (
            "a rule with no name",
            with_permissions(json!({ "": owner_replaces() })),
            false,
        ),
        (
            "a rule granting an action twice",
            with_permissions(json!({
                "edits": { "roles": "$owner", "actions": ["replace", "replace"] }
            })),
            false,
        ),
        (
            "a rule naming a subject twice",
            with_permissions(json!({
                "edits": { "roles": ["$owner", "$owner"], "actions": ["replace"] }
            })),
            false,
        ),
        (
            "a rule listing a field twice",
            with_permissions(json!({
                "edits": {
                    "roles": "$owner",
                    "actions": ["replace"],
                    "fields": ["label", "label"]
                }
            })),
            false,
        ),
        (
            "a rule listing distinct subjects, actions and fields",
            with_permissions(json!({
                "edits": {
                    "roles": ["$owner", "$contractOwner"],
                    "actions": ["replace", "delete"],
                    "fields": ["label"]
                }
            })),
            true,
        ),
        (
            "the actor ordering a where",
            reading_the_writer("ordered", "$actorId"),
            false,
        ),
        (
            "the actor keying a where",
            reading_the_writer("keyed", "$actorId"),
            false,
        ),
    ];
    for place in ["find", "hash", "equal", "not equal", "contains"] {
        cases.push((place, reading_the_writer(place, "$actorId"), true));
        cases.push((place, reading_the_writer(place, "$actorIds"), false));
    }
    // A rule reads the actor as it reads `$ownerId`, never through `$old.`
    for keyword in ["propertyConstraints", "deleteConstraints"] {
        for (read, admitted) in [
            ("$actorId", true),
            ("$old.$actorId", false),
            ("$actorIds", false),
        ] {
            cases.push((
                keyword,
                with_keywords(json!({
                    keyword: { "rule": { "notEqual": [read, "$ownerId"] } }
                })),
                admitted,
            ));
        }
    }
    for (what, schema, admitted) in cases {
        eprintln!("case: {what}");
        let verdict = checked_both_ways_admitting_permissions(schema);
        assert_eq!(verdict.is_ok(), admitted, "{what}: {verdict:?}");
    }
}

/// Whether a reference of a definition may name the writer `$actorId` is a constant of the
/// generation of the check, set by its entry point, whatever reference parse the version
/// selects: the check of `check_document_type_schema` 1 refuses it, that of 3 admits it, at
/// the latest protocol version and at its tables holding the generations before document
/// permissions alike.
#[test]
fn should_admit_the_actor_in_a_definition_as_a_constant_of_the_check_generation() {
    use crate::tests::fixtures::document_permissions::without_document_permissions;
    let latest = PlatformVersion::latest();
    let previous = without_document_permissions(latest);
    for platform_version in [&previous, latest] {
        let definition = |writer: &str| {
            let DocumentTypeDefinition::V0(definition) = DocumentTypeDefinition::try_from_schema(
                &Value::from(reading_the_writer("find", writer)),
                platform_version,
            )
            .expect("expected the schema to read as a definition");
            definition
        };
        let protocol_version = platform_version.protocol_version;
        for (writer, admitted_by_1) in [("$ownerId", true), ("$actorId", false)] {
            let definition = definition(writer);
            assert_eq!(
                check_document_type_definition(NAME, &definition, None, platform_version).is_ok(),
                admitted_by_1,
                "protocol version {protocol_version}: the check of generation 1 and {writer}"
            );
            assert!(
                check_document_type_definition_admitting_permissions(
                    NAME,
                    &definition,
                    None,
                    platform_version
                )
                .is_ok(),
                "protocol version {protocol_version}: the check of generation 3 admits {writer}"
            );
        }
        // A contract's definitions alone are checked with the rules of the generation its
        // version selects: the actor only where the version checks with generation 3
        let shared = SchemaDefinitions::try_from_schema_defs(
            &BTreeMap::from([(
                "member".to_string(),
                Value::from(identifier(json!({
                    "refersTo": {
                        "type": "permanentDocument",
                        "documentType": "a",
                        "findBy": { "a": "$actorId" }
                    }
                }))),
            )]),
            platform_version,
        )
        .expect("expected the definitions to read");
        let SchemaDefinitions::V0(shared) = &shared;
        let selects_3 = platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .schema
            .check_document_type_schema
            == 3;
        assert_eq!(
            super::check_shared_definitions(shared, platform_version).is_ok(),
            selects_3,
            "protocol version {protocol_version}: shared definitions naming the actor"
        );
    }
}

/// Every rule the check applies is the only one refusing some case above: with the rule left
/// out, a test fails. A rule that no case holds this way could be dropped, or never have
/// been needed, without a test noticing.
#[test]
fn should_have_a_case_each_rule_alone_refuses() {
    let tests: [(&str, fn()); 32] = [
        (
            "should_refuse_with_the_definition_error_at_the_keywords_an_author_writes",
            should_refuse_with_the_definition_error_at_the_keywords_an_author_writes,
        ),
        (
            "should_hold_the_root_lists_and_names_to_the_schema_check",
            should_hold_the_root_lists_and_names_to_the_schema_check,
        ),
        (
            "should_hold_the_root_properties_to_the_schema_check",
            should_hold_the_root_properties_to_the_schema_check,
        ),
        (
            "should_hold_the_aggregates_of_a_document_type_to_what_they_need",
            should_hold_the_aggregates_of_a_document_type_to_what_they_need,
        ),
        (
            "should_hold_moderator_abilities_fees_and_costs_to_their_ranges",
            should_hold_moderator_abilities_fees_and_costs_to_their_ranges,
        ),
        (
            "should_hold_the_keywords_of_a_property_to_their_values",
            should_hold_the_keywords_of_a_property_to_their_values,
        ),
        (
            "should_hold_an_integer_property_to_the_type_it_names",
            should_hold_an_integer_property_to_the_type_it_names,
        ),
        (
            "should_refuse_a_definition_that_names_no_integer_type",
            should_refuse_a_definition_that_names_no_integer_type,
        ),
        (
            "should_hold_the_numbers_of_a_property_to_the_schema_check",
            should_hold_the_numbers_of_a_property_to_the_schema_check,
        ),
        (
            "should_hold_generated_and_encrypted_properties_to_what_they_need",
            should_hold_generated_and_encrypted_properties_to_what_they_need,
        ),
        (
            "should_hold_identifiers_and_arrays_to_their_shape",
            should_hold_identifiers_and_arrays_to_their_shape,
        ),
        (
            "should_hold_objects_to_their_members",
            should_hold_objects_to_their_members,
        ),
        (
            "should_hold_the_element_of_a_typed_array_to_its_keywords",
            should_hold_the_element_of_a_typed_array_to_its_keywords,
        ),
        (
            "should_hold_the_contract_definitions_to_the_schema_check",
            should_hold_the_contract_definitions_to_the_schema_check,
        ),
        (
            "should_hold_indexes_to_their_counts_and_names",
            should_hold_indexes_to_their_counts_and_names,
        ),
        (
            "should_hold_contested_and_ranged_indexes_to_their_values",
            should_hold_contested_and_ranged_indexes_to_their_values,
        ),
        (
            "should_hold_index_name_lists_to_their_counts",
            should_hold_index_name_lists_to_their_counts,
        ),
        (
            "should_hold_index_aggregates_and_rankings_to_what_they_need",
            should_hold_index_aggregates_and_rankings_to_what_they_need,
        ),
        (
            "should_hold_a_reference_to_its_keywords_and_their_placement",
            should_hold_a_reference_to_its_keywords_and_their_placement,
        ),
        (
            "should_hold_a_key_reference_to_one_way_of_naming_the_identity",
            should_hold_a_key_reference_to_one_way_of_naming_the_identity,
        ),
        (
            "should_hold_lookups_and_conditions_to_their_grammar",
            should_hold_lookups_and_conditions_to_their_grammar,
        ),
        (
            "should_hold_lookup_constraints_to_their_grammar",
            should_hold_lookup_constraints_to_their_grammar,
        ),
        (
            "should_hold_combined_references_to_their_operands",
            should_hold_combined_references_to_their_operands,
        ),
        (
            "should_hold_a_target_read_from_the_referring_document_to_its_form",
            should_hold_a_target_read_from_the_referring_document_to_its_form,
        ),
        (
            "should_hold_document_type_requirements_to_their_grammar",
            should_hold_document_type_requirements_to_their_grammar,
        ),
        (
            "should_hold_an_owner_reference_to_what_an_owner_is",
            should_hold_an_owner_reference_to_what_an_owner_is,
        ),
        (
            "should_hold_the_rules_of_a_document_type_to_the_rule_language",
            should_hold_the_rules_of_a_document_type_to_the_rule_language,
        ),
        (
            "should_hold_the_operations_of_a_rule_to_the_rule_language",
            should_hold_the_operations_of_a_rule_to_the_rule_language,
        ),
        (
            "should_refuse_a_ref_that_does_not_name_a_definition_of_the_contract",
            should_refuse_a_ref_that_does_not_name_a_definition_of_the_contract,
        ),
        (
            "should_ask_nothing_of_a_retraction_or_an_immutable_condition",
            should_ask_nothing_of_a_retraction_or_an_immutable_condition,
        ),
        (
            "should_refuse_permissions_and_the_actor_where_the_version_reads_neither",
            should_refuse_permissions_and_the_actor_where_the_version_reads_neither,
        ),
        (
            "should_hold_permissions_and_actor_reads_to_the_schema_check_admitting_them",
            should_hold_permissions_and_actor_reads_to_the_schema_check_admitting_them,
        ),
    ];
    for (_, test) in tests {
        test();
    }
    let applied = super::RULES_APPLIED.with(|applied| applied.borrow().clone());
    let mut unheld = Vec::new();
    for site in &applied {
        super::RULE_LEFT_OUT.set(Some(*site));
        let noticed = tests
            .iter()
            .any(|(_, test)| std::panic::catch_unwind(test).is_err());
        super::RULE_LEFT_OUT.set(None);
        if !noticed {
            unheld.push(format!("{}:{}:{}", site.0, site.1, site.2));
        }
    }
    assert!(
        unheld.is_empty(),
        "no case is refused by these rules alone, {} of {}:\n{}",
        unheld.len(),
        applied.len(),
        unheld.join("\n")
    );
}
