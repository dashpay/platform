//! The schema check of registration through protocol version 14 in Platform's own code
//! against the `jsonschema` crate's (the document meta-schema, then the compile), on the
//! enriched schema alone and on registration, over written, corpus and generated document
//! types, and over schemas generated for the compile, each to the same verdict, the same
//! error code and the same cost of the validation operations billed. Most of it runs at
//! protocol version 14, whose meta-schema is v3; the tests that say so run at each protocol
//! version from 1.

use super::tests::{
    corpus_cases, definition_cases, generated_values, mutated_with_keys, written_cases, Case,
    GENERATED_KEYS,
};
use super::{check_document_type_schema_as_meta_schema, validating_json};
use crate::consensus::codes::ErrorWithCode;
use crate::data_contract::document_type::schema::legacy_schema::{
    refuse_what_compiling_refuses, same_json_form, unique_as_the_meta_schema_check_compared,
    LegacySchema, REGISTRATION_PATTERN_SIZE_LIMIT,
};
use crate::data_contract::document_type::schema::validate_max_depth;
use crate::data_contract::document_type::DocumentType;
use crate::data_contract::serialized_version::v1::DataContractInSerializationFormatV1;
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
use crate::data_contract::DataContract;
use crate::fee::Credits;
use crate::validation::crate_reference;
use crate::validation::operations::ProtocolValidationOperation;
use crate::ProtocolError;
use platform_value::{Identifier, Value};
use platform_version::version::PlatformVersion;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde_json::{json, Map as JsonMap, Value as JsonValue};
use std::collections::BTreeMap;
use std::sync::OnceLock;

/// What a check or a registration came to: the verdict and the error code, which a block's
/// results hold, or an error that is not a consensus error.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Outcome {
    Admitted,
    Refused(u32),
    Failed(String),
}

fn outcome<T>(result: Result<T, ProtocolError>) -> Outcome {
    match result {
        Ok(_) => Outcome::Admitted,
        Err(ProtocolError::ConsensusError(error)) => Outcome::Refused(error.code()),
        Err(other) => Outcome::Failed(format!("{other:?}").chars().take(200).collect()),
    }
}

fn protocol_14() -> &'static PlatformVersion {
    PlatformVersion::get(14).expect("expected protocol version 14")
}

/// The document meta-schema `platform_version` holds a schema to.
fn meta_schema_of(platform_version: &PlatformVersion) -> u16 {
    platform_version
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .document_type_schema
}

/// `root` held to document meta-schema v3 as the JSON Schema it is written in, then to what
/// compiling it refuses: a second way to what the rules written out for v3 decide.
fn held_to_meta_schema_v3_as_written(root: &Value) -> Result<(), ProtocolError> {
    static META_SCHEMA: OnceLock<LegacySchema> = OnceLock::new();
    let meta_schema = META_SCHEMA.get_or_init(|| {
        let written = serde_json::from_str(include_str!(
            "../../../../../../schema/meta_schemas/document/v3/document-meta.json"
        ))
        .expect("expected meta-schema v3 to be JSON");
        LegacySchema::compile(written, Some(REGISTRATION_PATTERN_SIZE_LIMIT))
            .expect("expected meta-schema v3 to compile")
    });
    let root = validating_json(root)?;
    meta_schema
        .validate(&root)
        .map_err(|violation| ProtocolError::ConsensusError(Box::new(violation.into())))?;
    refuse_what_compiling_refuses(&root, Some(REGISTRATION_PATTERN_SIZE_LIMIT))
        .map_err(|refusal| ProtocolError::ConsensusError(Box::new(refusal.into())))
}

/// The schema check alone of `root`, an enriched document schema, at `platform_version`:
/// through the crate, and in Platform's own code. For meta-schema v3 the second also holds
/// what the meta-schema gives as the JSON Schema it is written in, where that differs from
/// the rules written out for it.
fn checks_at(root: &Value, platform_version: &PlatformVersion) -> (Outcome, Outcome) {
    let meta_schema = meta_schema_of(platform_version);
    let through_the_crate = outcome(crate_reference::check_document_type_schema(
        root,
        meta_schema,
        "the schema check through the crate",
        platform_version,
    ));
    let native = outcome(check_document_type_schema_as_meta_schema(
        root,
        meta_schema,
        "the schema check",
        platform_version,
    ));
    if meta_schema == 3 {
        let as_written = outcome(held_to_meta_schema_v3_as_written(root));
        if as_written != native {
            return (
                through_the_crate,
                Outcome::Failed(format!(
                    "the rules of meta-schema v3 give {native:?}, the meta-schema as written \
                     {as_written:?}"
                )),
            );
        }
    }
    (through_the_crate, native)
}

fn checks(root: &Value) -> (Outcome, Outcome) {
    checks_at(root, protocol_14())
}

/// Whether registration runs the schema check on `root` at `platform_version`: the depth
/// check before it passes.
fn reaches_the_schema_check_at(root: &Value, platform_version: &PlatformVersion) -> bool {
    validate_max_depth(root, platform_version).is_ok_and(|result| result.is_valid())
}

fn reaches_the_schema_check(root: &Value) -> bool {
    reaches_the_schema_check_at(root, protocol_14())
}

/// What a registration came to, and the processing cost of the validation operations it
/// billed.
type Registered = (Outcome, Credits);

/// The cost of `operations` under the fee schedule of `platform_version`.
fn cost(operations: &[ProtocolValidationOperation], platform_version: &PlatformVersion) -> Credits {
    operations.iter().fold(0, |total: Credits, operation| {
        total.saturating_add(operation.processing_cost(platform_version))
    })
}

/// The registration of `case` at `platform_version`, through the crate or in Platform's own
/// code.
fn registration(
    case: &Case,
    through_the_crate: bool,
    platform_version: &PlatformVersion,
) -> Option<Registered> {
    let schema_defs = case.schema_defs()?;
    let _crate = through_the_crate.then(crate_reference::select);
    let mut operations = vec![];
    let registered = outcome(DocumentType::try_from_schema(
        case.contract_id,
        1,
        case.config.version(),
        &case.name,
        Value::from(case.schema.clone()),
        schema_defs.as_ref(),
        &case.tokens,
        &case.config,
        true,
        &mut operations,
        platform_version,
    ));
    Some((registered, cost(&operations, platform_version)))
}

#[derive(Default, Debug)]
struct Tally {
    checked: usize,
    admitted: usize,
    refused: usize,
    registered: usize,
    registration_refused: usize,
}

/// Every difference of `cases` between the crate and Platform's own check at protocol version
/// 14, alone and in registration.
fn differences(cases: &[Case], tally: &mut Tally) -> Vec<String> {
    differences_at(cases, tally, protocol_14())
}

/// [`differences`] at `platform_version`.
fn differences_at(
    cases: &[Case],
    tally: &mut Tally,
    platform_version: &PlatformVersion,
) -> Vec<String> {
    let mut found = Vec::new();
    for case in cases {
        if let Some(root) = case.root(platform_version) {
            if reaches_the_schema_check_at(&root, platform_version) {
                tally.checked += 1;
                let (expected, actual) = checks_at(&root, platform_version);
                match &expected {
                    Outcome::Admitted => tally.admitted += 1,
                    _ => tally.refused += 1,
                }
                if expected != actual {
                    found.push(format!(
                        "{}: the check gives {actual:?} where the crate gave {expected:?}\n{:#}",
                        case.origin, case.schema
                    ));
                    continue;
                }
            }
        }
        let (Some(expected), Some(actual)) = (
            registration(case, true, platform_version),
            registration(case, false, platform_version),
        ) else {
            continue;
        };
        match &expected.0 {
            Outcome::Admitted => tally.registered += 1,
            _ => tally.registration_refused += 1,
        }
        if expected != actual {
            found.push(format!(
                "{}: registration gives {actual:?} where the crate gave {expected:?}\n{:#}",
                case.origin, case.schema
            ));
        }
    }
    found
}

fn assert_no_differences(cases: &[Case]) -> Tally {
    let mut tally = Tally::default();
    let found = differences(cases, &mut tally);
    assert!(
        found.is_empty(),
        "{} differences, the first: {}",
        found.len(),
        found
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n")
    );
    tally
}

/// Values a generated change sets, with those that tell meta-schema v3 from protocol version
/// 15's grammar and those the compile refuses.
fn protocol_14_values() -> Vec<JsonValue> {
    let mut values = generated_values();
    values.extend([
        json!(0.0),
        json!(-0.0),
        json!(5.0),
        json!(-5),
        json!(1e300),
        json!(2),
        json!({ "entrySize": 32 }),
        json!("$self.owner"),
        json!(["permanentDocument", "moderatedDocument"]),
        json!({ "properties": { "slot": { "name": "$any", "type": "string" } } }),
        json!("sys.tokens.decimals"),
        json!("sys.stringTransformations.lowercase"),
        json!("uuid"),
        json!("uri-reference"),
        json!("email"),
        json!("regex"),
        json!("(?=a)"),
        json!("("),
        json!("\\cA"),
        json!("\\d+"),
        json!("x".repeat(256)),
        json!("x".repeat(257)),
        json!("é".repeat(200)),
        json!([0.0, -0.0]),
        json!([1, 1.0]),
        json!({ "a": "asc" }),
        json!({ "unevaluatedProperties": false, "properties": { "a": { "format": "uuid" } } }),
        json!({ "patternProperties": { "(": {} } }),
        json!({ "type": "string", "maxLength": 5.0 }),
        json!({ "type": "integr" }),
        json!({ "contains": 5 }),
        json!({ "format": "uuid" }),
        json!({ "pattern": "(?=a)" }),
        json!({ "$id": "http://[" }),
        json!({ "dependentRequired": { "a": ["b", "b"] } }),
        json!({
            "type": "permanentDocument",
            "contractId": "$self.owner",
            "documentType": "$self.kind",
        }),
        json!({ "fieldMatches": [{ "field": "a", "regexPattern": "a" }], "resolution": 2 }),
    ]);
    values
}

/// Keys a generated change adds or renames to: those of the other generated tests, the keys
/// protocol version 15 adds, and keywords the compile reads that meta-schema v3 does not.
fn protocol_14_keys() -> Vec<&'static str> {
    let mut keys = GENERATED_KEYS.to_vec();
    keys.extend([
        "private",
        "documentTypeRequirements",
        "contractId",
        "resolution",
        "contested",
        "contains",
        "unevaluatedProperties",
        "patternProperties",
        "minContains",
        "allOf",
        "function",
        "params",
    ]);
    keys
}

#[test]
fn should_check_every_written_and_corpus_document_type_as_the_crate_did() {
    let mut cases = written_cases();
    cases.extend(corpus_cases());
    let tally = assert_no_differences(&cases);
    assert!(tally.admitted > 1000, "{tally:?}");
}

/// The definition cases a contract registers: all but the one read as a contract holds it
/// alone.
fn registered_definition_cases() -> Vec<Case> {
    let definition_cases = definition_cases();
    definition_cases
        .cases
        .into_iter()
        .filter(|case| case.origin != definition_cases.read_as_held_alone)
        .collect()
}

/// Runs `test` on a thread with room for the crate's recursion through deeply nested rules in a
/// debug build.
fn with_a_large_stack(test: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(256 * 1024 * 1024)
        .spawn(test)
        .expect("expected a test thread")
        .join()
        .expect("expected the test to pass");
}

#[test]
fn should_check_every_definition_case_as_the_crate_did() {
    with_a_large_stack(|| {
        let tally = assert_no_differences(&registered_definition_cases());
        assert!(tally.refused > 100, "{tally:?}");
        assert!(tally.admitted > 100, "{tally:?}");
    });
}

#[test]
fn should_check_generated_document_types_as_the_crate_did() {
    let values = protocol_14_values();
    let keys = protocol_14_keys();
    let mut rng = StdRng::seed_from_u64(14);
    let cases: Vec<Case> = written_cases()
        .iter()
        .flat_map(|case| {
            (0..300)
                .map(|_| mutated_with_keys(case, &mut rng, &values, &keys))
                .collect::<Vec<_>>()
        })
        .collect();
    let tally = assert_no_differences(&cases);
    assert!(tally.refused > 1000, "{tally:?}");
    assert!(tally.admitted > 100, "{tally:?}");
}

#[test]
fn should_check_generated_definition_cases_as_the_crate_did() {
    with_a_large_stack(|| {
        let values = protocol_14_values();
        let keys = protocol_14_keys();
        let mut rng = StdRng::seed_from_u64(1414);
        let cases: Vec<Case> = registered_definition_cases()
            .iter()
            .flat_map(|case| {
                (0..3)
                    .map(|_| mutated_with_keys(case, &mut rng, &values, &keys))
                    .collect::<Vec<_>>()
            })
            .collect();
        let tally = assert_no_differences(&cases);
        assert!(tally.refused > 1000, "{tally:?}");
    });
}

#[test]
fn should_check_generated_corpus_document_types_as_the_crate_did() {
    let values = protocol_14_values();
    let keys = protocol_14_keys();
    let mut rng = StdRng::seed_from_u64(1403);
    let cases: Vec<Case> = corpus_cases()
        .iter()
        .flat_map(|case| {
            (0..2)
                .map(|_| mutated_with_keys(case, &mut rng, &values, &keys))
                .collect::<Vec<_>>()
        })
        .collect();
    let tally = assert_no_differences(&cases);
    assert!(tally.refused > 1000, "{tally:?}");
}

// ---- the rules meta-schema v3 holds a schema to where protocol version 15 does otherwise ----

/// A written case with `change` made to its schema.
fn written_with(what: &str, change: impl FnOnce(&mut JsonValue)) -> Case {
    let mut case = written_cases()
        .into_iter()
        .next()
        .expect("expected a written case");
    change(&mut case.schema);
    case.origin = what.to_string();
    case
}

/// The outcome of the schema check of `case` through the crate, after asserting the native
/// check gives it too.
fn checked_alike(case: &Case) -> Outcome {
    let root = case
        .root(protocol_14())
        .unwrap_or_else(|| panic!("{}: expected a root", case.origin));
    let (expected, actual) = checks(&root);
    assert_eq!(actual, expected, "{}", case.origin);
    let (Some(expected), Some(actual)) = (
        registration(case, true, protocol_14()),
        registration(case, false, protocol_14()),
    ) else {
        panic!("{}: expected definitions", case.origin);
    };
    assert_eq!(actual, expected, "{}: registration", case.origin);
    expected.0
}

/// The first property of the written case's schema.
fn first_property(schema: &mut JsonValue) -> &mut JsonValue {
    schema["properties"]
        .as_object_mut()
        .and_then(|properties| properties.values_mut().next())
        .expect("expected a property")
}

#[test]
fn should_refuse_the_keys_protocol_version_15_adds_to_a_document_schema() {
    for (key, value) in [
        ("private", json!({ "entrySize": 32 })),
        ("canBeErased", json!(true)),
    ] {
        let case = written_with(key, |schema| {
            schema[key] = value;
        });
        assert_eq!(checked_alike(&case), Outcome::Refused(10101), "{key}");
    }
}

#[test]
fn should_hold_an_index_property_name_to_256_characters() {
    let index_on = |name: &str| {
        let name = name.to_string();
        written_with(
            &format!("an index on a {}-character name", name.chars().count()),
            |schema| {
                schema["indices"] = json!([{ "name": "byName", "properties": [{ name: "asc" }] }]);
            },
        )
    };
    // 256 two-byte characters: past GroveDB's 255 bytes, within the meta-schema's characters
    assert_ne!(
        checked_alike(&index_on(&"é".repeat(256))),
        Outcome::Refused(10101)
    );
    assert_eq!(
        checked_alike(&index_on(&"x".repeat(257))),
        Outcome::Refused(10101)
    );
}

#[test]
fn should_compare_unique_lists_as_the_meta_schema_check_did() {
    // Up to 15 items numbers compare by value: `0.0` and `-0.0`, `1` and `1.0`, are alike
    let mut short: Vec<JsonValue> = (2..15).map(|number| json!(number)).collect();
    short.extend([json!(0.0), json!(-0.0)]);
    assert!(!unique_as_the_meta_schema_check_compared(&short));
    assert!(!unique_as_the_meta_schema_check_compared(&[
        json!(1),
        json!(1.0)
    ]));
    // Past 15 by value and form: neither pair is alike
    let mut long: Vec<JsonValue> = (2..16).map(|number| json!(number)).collect();
    long.extend([json!(0.0), json!(-0.0)]);
    assert!(unique_as_the_meta_schema_check_compared(&long));
    let mut long_ints: Vec<JsonValue> = (2..16).map(|number| json!(number)).collect();
    long_ints.extend([json!(1), json!(1.0)]);
    assert!(unique_as_the_meta_schema_check_compared(&long_ints));
    let mut long_repeat: Vec<JsonValue> = (2..16).map(|number| json!(number)).collect();
    long_repeat.extend([json!({ "a": [0.5] }), json!({ "a": [0.5] })]);
    assert!(!unique_as_the_meta_schema_check_compared(&long_repeat));

    for (what, members) in [("short", short), ("long", long), ("long ints", long_ints)] {
        let case = written_with(&format!("an enum, {what}"), |schema| {
            *first_property(schema) = json!({ "type": "number", "enum": members, "position": 0 });
        });
        checked_alike(&case);
    }
}

#[test]
fn should_refuse_the_grammar_protocol_version_15_adds() {
    let cases = [
        written_with("a function generating decimals", |schema| {
            *first_property(schema) = json!({
                "type": "integer",
                "generatedFrom": { "function": "sys.tokens.decimals", "params": ["a"] },
                "position": 0,
            });
        }),
        written_with("a contest decided among documents", |schema| {
            let name = schema["properties"]
                .as_object()
                .and_then(|properties| properties.keys().next().cloned())
                .expect("expected a property");
            schema["indices"] = json!([{
                "name": "contested",
                "unique": true,
                "properties": [{ name: "asc" }],
                "contested": { "resolution": 2 },
            }]);
        }),
        written_with(
            "a reference naming its target through the document",
            |schema| {
                *first_property(schema) = json!({
                    "type": "array",
                    "byteArray": true,
                    "minItems": 32,
                    "maxItems": 32,
                    "contentMediaType": "application/x.dash.dpp.identifier",
                    "refersTo": {
                        "type": "permanentDocument",
                        "contractId": "$self.contract",
                        "documentType": "$self.kind",
                    },
                    "position": 0,
                });
            },
        ),
        written_with("a reference with requirements of its type", |schema| {
            *first_property(schema) = json!({
                "type": "array",
                "byteArray": true,
                "minItems": 32,
                "maxItems": 32,
                "contentMediaType": "application/x.dash.dpp.identifier",
                "refersTo": {
                    "type": "permanentDocument",
                    "documentType": "post",
                    "documentTypeRequirements": {
                        "properties": { "slot": { "name": "$any", "type": "string" } },
                    },
                },
                "position": 0,
            });
        }),
    ];
    for case in cases {
        assert_eq!(
            checked_alike(&case),
            Outcome::Refused(10101),
            "{}",
            case.origin
        );
    }
}

// ---- what the compile refused ----

/// A byte array property whose items must hold one `contains` admits.
fn byte_array_containing(contains: JsonValue) -> JsonValue {
    json!({
        "type": "array",
        "byteArray": true,
        "maxItems": 5,
        "contains": contains,
        "position": 0,
    })
}

#[test]
fn should_refuse_what_compiling_the_schema_refused() {
    let refused: Vec<(&str, JsonValue)> = vec![
        (
            "an unknown format",
            json!({ "type": "string", "maxLength": 10, "format": "uuid", "position": 0 }),
        ),
        (
            "a format of another draft",
            json!({ "type": "string", "maxLength": 10, "format": "uri-reference", "position": 0 }),
        ),
        (
            "a pattern that does not parse",
            json!({ "type": "string", "maxLength": 10, "pattern": "(", "position": 0 }),
        ),
        (
            "a pattern with a look-ahead",
            json!({ "type": "string", "maxLength": 10, "pattern": "(?=a)", "position": 0 }),
        ),
        (
            "a pattern past the size limit",
            json!({ "type": "string", "maxLength": 10, "pattern": "\\p{L}{1000}", "position": 0 }),
        ),
        (
            "a length written as a float",
            json!({ "type": "string", "maxLength": 5.0, "position": 0 }),
        ),
        (
            "a count of items written as a float",
            json!({ "type": "array", "byteArray": true, "maxItems": 5.0, "position": 0 }),
        ),
        (
            "a contains that is no schema",
            byte_array_containing(json!(5)),
        ),
        (
            "a contains with an unknown format",
            byte_array_containing(json!({ "format": "uuid" })),
        ),
        (
            "a contains with a pattern property that does not compile",
            byte_array_containing(json!({ "patternProperties": { "(": {} } })),
        ),
        (
            "a contains with an unknown type",
            byte_array_containing(json!({ "type": "integr" })),
        ),
        (
            "a contains with an $id that is no URL",
            byte_array_containing(json!({ "$id": "http://[" })),
        ),
        (
            "a contains with an unevaluated property of an unknown format",
            byte_array_containing(json!({ "unevaluatedProperties": { "format": "uuid" } })),
        ),
    ];
    for (what, property) in refused {
        let case = written_with(what, |schema| {
            *first_property(schema) = property;
        });
        assert_eq!(checked_alike(&case), Outcome::Refused(10101), "{what}");
    }
    let admitted: Vec<(&str, JsonValue)> = vec![
        (
            "a pattern with a control escape",
            json!({ "type": "string", "maxLength": 10, "pattern": "\\cA", "position": 0 }),
        ),
        (
            "a contains with a pattern property of a digit class",
            byte_array_containing(json!({ "patternProperties": { "\\d": {} } })),
        ),
        (
            "a contains with an if and no branch",
            byte_array_containing(json!({ "if": 5 })),
        ),
        (
            "a contains with items that are no schema",
            byte_array_containing(json!({ "items": 5 })),
        ),
    ];
    for (what, property) in admitted {
        let case = written_with(what, |schema| {
            *first_property(schema) = property;
        });
        checked_alike(&case);
    }
    for format in [
        "date",
        "date-time",
        "email",
        "hostname",
        "idn-email",
        "ipv4",
        "ipv6",
        "regex",
        "time",
        "uri",
    ] {
        let case = written_with(&format!("the format {format}"), |schema| {
            *first_property(schema) =
                json!({ "type": "string", "maxLength": 10, "format": format, "position": 0 });
        });
        assert_ne!(checked_alike(&case), Outcome::Refused(10101), "{format}");
    }
}

// ---- generated schemas for the compile ----

/// The keywords a generated schema holds: every one the compile builds, and some it does not.
const COMPILE_KEYWORDS: [&str; 47] = [
    "$ref",
    "$id",
    "$defs",
    "additionalItems",
    "additionalProperties",
    "allOf",
    "anyOf",
    "oneOf",
    "not",
    "const",
    "contains",
    "minContains",
    "maxContains",
    "contentMediaType",
    "contentEncoding",
    "dependencies",
    "dependentRequired",
    "dependentSchemas",
    "enum",
    "exclusiveMaximum",
    "exclusiveMinimum",
    "maximum",
    "minimum",
    "multipleOf",
    "format",
    "if",
    "then",
    "else",
    "items",
    "prefixItems",
    "maxItems",
    "minItems",
    "maxLength",
    "minLength",
    "maxProperties",
    "minProperties",
    "pattern",
    "patternProperties",
    "properties",
    "propertyNames",
    "required",
    "type",
    "unevaluatedProperties",
    "uniqueItems",
    "byteArray",
    "examples",
    "unknownKeyword",
];

fn pick<T: Clone>(rng: &mut StdRng, from: &[T]) -> T {
    from[rng.gen_range(0..from.len())].clone()
}

/// A value of no particular shape.
fn odd_value(rng: &mut StdRng) -> JsonValue {
    pick(
        rng,
        &[
            json!(null),
            json!(true),
            json!(false),
            json!(0),
            json!(3),
            json!(-1),
            json!(5.0),
            json!(1.5),
            json!("a"),
            json!([]),
            json!(["a"]),
            json!(["a", "a"]),
            json!(["a", 1]),
            json!([0.0, -0.0]),
            json!({}),
            json!({ "a": 1 }),
            json!({ "$id": "http://[" }),
        ],
    )
}

/// A generated schema, `depth` levels at most.
fn generated_schema(rng: &mut StdRng, depth: usize) -> JsonValue {
    if depth == 0 || rng.gen_bool(0.25) {
        return pick(
            rng,
            &[
                json!(true),
                json!(false),
                json!({}),
                json!({ "type": "string" }),
                json!(5),
                json!("x"),
            ],
        );
    }
    let mut map = JsonMap::new();
    for _ in 0..rng.gen_range(1..4) {
        let keyword = pick(rng, &COMPILE_KEYWORDS);
        let value = if rng.gen_bool(0.1) {
            odd_value(rng)
        } else {
            generated_keyword(rng, keyword, depth)
        };
        map.insert(keyword.to_string(), value);
    }
    JsonValue::Object(map)
}

/// A value of `keyword` as a schema would write it, most of the time.
fn generated_keyword(rng: &mut StdRng, keyword: &str, depth: usize) -> JsonValue {
    match keyword {
        "$ref" => pick(
            rng,
            &[
                json!("#/properties"),
                json!("#/$defs"),
                json!("#/properties/$createdAt"),
                json!("#/nothing"),
                json!("#/additionalProperties"),
                json!("#/$schema"),
            ],
        ),
        "$id" => pick(
            rng,
            &[
                json!("#"),
                json!("#a"),
                json!("http://["),
                json!("urn:a:b"),
                json!("mailto:a"),
                json!("relative"),
                json!("sub/"),
            ],
        ),
        "additionalItems"
        | "additionalProperties"
        | "contains"
        | "not"
        | "if"
        | "then"
        | "else"
        | "items"
        | "propertyNames"
        | "unevaluatedProperties" => generated_schema(rng, depth - 1),
        "allOf" | "anyOf" | "oneOf" | "prefixItems" => JsonValue::Array(
            (0..rng.gen_range(0..3))
                .map(|_| generated_schema(rng, depth - 1))
                .collect(),
        ),
        "properties" | "dependentSchemas" | "$defs" | "patternProperties" => {
            let names = if keyword == "patternProperties" {
                vec!["a", "(", "\\d", "\\cA", "(?=a)", "[a-z]+"]
            } else {
                vec!["a", "b", "$id"]
            };
            JsonValue::Object(
                (0..rng.gen_range(0..3))
                    .map(|_| {
                        (
                            pick(rng, &names).to_string(),
                            generated_schema(rng, depth - 1),
                        )
                    })
                    .collect(),
            )
        }
        "dependencies" => json!({
            "a": if rng.gen_bool(0.5) { json!(["b"]) } else { generated_schema(rng, depth - 1) },
        }),
        "dependentRequired" => pick(
            rng,
            &[
                json!({ "a": ["b"] }),
                json!({ "a": ["b", "b"] }),
                json!({ "a": [1] }),
                json!({ "a": "b" }),
            ],
        ),
        "format" => pick(
            rng,
            &[
                json!("date"),
                json!("email"),
                json!("regex"),
                json!("uri"),
                json!("uuid"),
                json!("duration"),
                json!("json-pointer"),
            ],
        ),
        "pattern" => pick(
            rng,
            &[
                json!("a"),
                json!("("),
                json!("\\d"),
                json!("\\cA"),
                json!("(?=a)"),
            ],
        ),
        "type" => pick(
            rng,
            &[
                json!("string"),
                json!("integr"),
                json!(["string", "null"]),
                json!(["string"]),
                json!([5]),
                json!([]),
            ],
        ),
        "required" => pick(
            rng,
            &[json!(["a"]), json!([1]), json!([]), json!(["a", "a"])],
        ),
        "enum" => pick(rng, &[json!([1, 2]), json!([]), json!([0.0, -0.0])]),
        "maxItems" | "minItems" | "maxLength" | "minLength" | "maxProperties" | "minProperties"
        | "minContains" | "maxContains" => pick(rng, &[json!(1), json!(0), json!(5.0), json!(-1)]),
        "maximum" | "minimum" | "exclusiveMaximum" | "exclusiveMinimum" | "multipleOf" => {
            pick(rng, &[json!(1), json!(0.5), json!(-1)])
        }
        "uniqueItems" | "byteArray" => pick(rng, &[json!(true), json!(false)]),
        _ => odd_value(rng),
    }
}

#[test]
fn should_refuse_generated_schemas_as_compiling_them_did() {
    let written = written_cases();
    let mut rng = StdRng::seed_from_u64(202012);
    let mut tally = Tally::default();
    let mut found = Vec::new();
    for round in 0..6000 {
        let host = &written[round % written.len()];
        let schema = generated_schema(&mut rng, 4);
        let mut case = host.clone();
        case.origin = format!("generated schema {round}");
        if rng.gen_bool(0.5) {
            case.schema["properties"]["$createdAt"] = schema;
        } else {
            *first_property(&mut case.schema) = json!({
                "type": "array",
                "byteArray": true,
                "maxItems": 5,
                "contains": schema,
                "position": 0,
            });
        }
        found.extend(differences(&[case], &mut tally));
    }
    assert!(
        found.is_empty(),
        "{} differences, the first: {}",
        found.len(),
        found
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n")
    );
    assert!(tally.refused > 1000, "{tally:?}");
    assert!(tally.admitted > 500, "{tally:?}");
}

// ---- pinned cases: the schema check alone, the document type and the contract ----

/// The registration of a contract holding `case`'s document type alone, from its serialized
/// form with full validation, as a node registers one.
fn contract_registration(
    case: &Case,
    through_the_crate: bool,
    platform_version: &PlatformVersion,
) -> Option<Registered> {
    let schema_defs = case.schema_defs()?;
    let _crate = through_the_crate.then(crate_reference::select);
    let mut operations = vec![];
    let format = DataContractInSerializationFormat::V1(DataContractInSerializationFormatV1 {
        id: case.contract_id,
        config: case.config.clone(),
        version: 1,
        owner_id: Identifier::new([2; 32]),
        schema_defs,
        document_schemas: BTreeMap::from([(case.name.clone(), Value::from(case.schema.clone()))]),
        created_at: None,
        updated_at: None,
        created_at_block_height: None,
        updated_at_block_height: None,
        created_at_epoch: None,
        updated_at_epoch: None,
        groups: BTreeMap::new(),
        tokens: case.tokens.clone(),
        keywords: Vec::new(),
        description: None,
    });
    let registered = outcome(DataContract::try_from_platform_versioned(
        format,
        true,
        &mut operations,
        platform_version,
    ));
    Some((registered, cost(&operations, platform_version)))
}

/// What the crate gave `case` at protocol version 14: its schema check alone, the document
/// type's registration and the contract's, after asserting Platform's own check gives each of
/// them too.
fn pinned(case: &Case) -> [Outcome; 3] {
    let root = case
        .root(protocol_14())
        .unwrap_or_else(|| panic!("{}: expected a root", case.origin));
    assert!(
        reaches_the_schema_check(&root),
        "{}: {:?}",
        case.origin,
        validate_max_depth(&root, protocol_14()).map(|result| result.errors)
    );
    let (expected_check, actual_check) = checks(&root);
    assert_eq!(
        actual_check, expected_check,
        "{}: the schema check",
        case.origin
    );
    let mut found = [expected_check, Outcome::Admitted, Outcome::Admitted];
    for (slot, register) in [
        (
            1,
            registration as fn(&Case, bool, &PlatformVersion) -> Option<Registered>,
        ),
        (2, contract_registration),
    ] {
        let (Some(expected), Some(actual)) = (
            register(case, true, protocol_14()),
            register(case, false, protocol_14()),
        ) else {
            panic!("{}: expected definitions", case.origin);
        };
        assert_eq!(actual, expected, "{}: registration {slot}", case.origin);
        found[slot] = expected.0;
    }
    found
}

/// A document type of one string property and no definitions, with `change` made to its
/// schema.
fn plain_with(what: &str, change: impl FnOnce(&mut JsonValue)) -> Case {
    let mut case = written_with(what, |schema| {
        *schema = json!({
            "type": "object",
            "properties": { "label": { "type": "string", "maxLength": 10, "position": 0 } },
            "additionalProperties": false,
        });
        change(schema);
    });
    case.defs = None;
    case
}

#[test]
fn should_resolve_a_reference_beneath_a_relative_id_from_the_document_root() {
    // A relative `$id` names the schema holding it, but leaves the base of a reference made
    // in it at the document's root, where a fragment is read
    for (id, reference) in [
        ("relative", "#/additionalProperties"),
        ("sub/schema", "#/additionalProperties"),
        ("sub/", "#/$schema"),
        ("#anchor", "#/additionalProperties"),
    ] {
        let case = plain_with(&format!("a reference beneath $id {id}"), |schema| {
            *first_property(schema) = byte_array_containing(json!({
                "$id": id,
                "unevaluatedProperties": false,
                "$ref": reference,
            }));
        });
        let [check, ..] = pinned(&case);
        assert_eq!(check, Outcome::Admitted, "{}", case.origin);
    }
    // Under an absolute `$id`, the reference is read in the schema it names, as before
    let case = plain_with("a reference beneath an absolute $id", |schema| {
        *first_property(schema) = byte_array_containing(json!({
            "$id": "https://example.com/item",
            "unevaluatedProperties": false,
            "$ref": "#/additionalProperties",
        }));
    });
    let [check, ..] = pinned(&case);
    assert_eq!(check, Outcome::Refused(10101), "{}", case.origin);
}

#[test]
fn should_leave_the_patterns_of_a_contains_to_the_compile_that_reaches_them() {
    let contains_a_broken_pattern = byte_array_containing(json!({ "pattern": "(" }));
    // In a definition nothing refers to, the compile never reaches it
    let mut unused = plain_with("a broken pattern in an unused definition", |_| {});
    let mut definition = contains_a_broken_pattern.clone();
    if let Some(definition) = definition.as_object_mut() {
        definition.remove("position");
    }
    let mut defs = unused
        .defs
        .clone()
        .and_then(|defs| defs.as_object().cloned())
        .unwrap_or_default();
    defs.insert("unused".to_string(), definition);
    unused.defs = Some(JsonValue::Object(defs));
    let [check, ..] = pinned(&unused);
    assert_eq!(check, Outcome::Admitted, "{}", unused.origin);
    // On a property of the document, and on a system property, it compiles and is refused
    let used = plain_with("a broken pattern in a property", |schema| {
        *first_property(schema) = contains_a_broken_pattern.clone();
    });
    assert_eq!(pinned(&used)[0], Outcome::Refused(10101), "{}", used.origin);
    let system = plain_with("a broken pattern in a system property", |schema| {
        schema["properties"]["$createdAt"] = json!({ "pattern": "(" });
    });
    assert_eq!(
        pinned(&system)[0],
        Outcome::Refused(10101),
        "{}",
        system.origin
    );
}

#[test]
fn should_find_a_repeat_past_15_items_as_a_scan_of_every_pair_does() {
    let pool = [
        json!(null),
        json!(true),
        json!(0),
        json!(1),
        json!(-1),
        json!(1.0),
        json!(0.0),
        json!(-0.0),
        json!(0.5),
        json!("a"),
        json!([0.0]),
        json!([-0.0]),
        json!([1, "a"]),
        json!({ "a": 1, "b": [0.0] }),
        json!({ "b": [0.0], "a": 1 }),
        json!({ "a": 1.0, "b": [0.0] }),
        json!({ "a": { "c": -0.0 } }),
    ];
    let mut rng = StdRng::seed_from_u64(1516);
    let (mut repeats, mut uniques) = (0, 0);
    for round in 0..20000 {
        let length = rng.gen_range(16..40);
        let items: Vec<JsonValue> = (0..length)
            .map(|index| {
                if rng.gen_bool(0.9) {
                    json!([round, index])
                } else {
                    pick(&mut rng, &pool)
                }
            })
            .collect();
        let every_pair_unique = items.iter().enumerate().all(|(index, item)| {
            items
                .iter()
                .skip(index + 1)
                .all(|other| !same_json_form(item, other))
        });
        assert_eq!(
            unique_as_the_meta_schema_check_compared(&items),
            every_pair_unique,
            "{items:?}"
        );
        if every_pair_unique {
            uniques += 1;
        } else {
            repeats += 1;
        }
    }
    assert!(repeats > 1000 && uniques > 1000, "{repeats} {uniques}");
}
