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
use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::document_type::property_constraints::DocumentSystemValues;
use crate::data_contract::document_type::schema::legacy_schema::tests::{
    instance as generated_instance, schema_at_the_root, schema_below_a_member,
};
use crate::data_contract::document_type::schema::legacy_schema::{
    same_json_form, unique_as_the_meta_schema_check_compared, LegacySchema,
    REGISTRATION_PATTERN_SIZE_LIMIT,
};
use crate::data_contract::document_type::schema::validate_max_depth;
use crate::data_contract::document_type::DocumentType;
use crate::data_contract::serialized_version::v1::DataContractInSerializationFormatV1;
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
use crate::data_contract::validate_document::DataContractDocumentValidationMethodsV0;
use crate::data_contract::DataContract;
use crate::fee::Credits;
use crate::validation::crate_reference;
use crate::validation::operations::ProtocolValidationOperation;
use crate::validation::SimpleConsensusValidationResult;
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
    LegacySchema::compile(root, Some(REGISTRATION_PATTERN_SIZE_LIMIT))
        .map(drop)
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

    let with_members = |what: &str, members: Vec<JsonValue>| {
        written_with(&format!("an enum, {what}"), |schema| {
            *first_property(schema) = json!({ "type": "number", "enum": members, "position": 0 });
        })
    };
    for (what, members) in [("short", short), ("long ints", long_ints)] {
        checked_alike(&with_members(what, members));
    }
    // A list past 15 items holding both zeros is held to the rule of this code alone, which
    // takes the two for different members and admits the list. It is kept out of the
    // comparisons with the crate.
    let (registered, _) = registration(&with_members("long", long), false, protocol_14())
        .expect("expected definitions");
    assert_eq!(registered, Outcome::Admitted);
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

// ---- each protocol version that checked a schema through the crate ----

/// The protocol versions whose schema and document checks went through the crate.
fn protocol_versions_through_14() -> impl Iterator<Item = &'static PlatformVersion> {
    (1..=14).filter_map(|version| PlatformVersion::get(version).ok())
}

fn assert_no_differences_at(cases: &[Case], platform_version: &PlatformVersion) -> Tally {
    let mut tally = Tally::default();
    let found = differences_at(cases, &mut tally, platform_version);
    assert!(
        found.is_empty(),
        "protocol version {}: {} differences, the first: {}",
        platform_version.protocol_version,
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

#[test]
fn should_check_every_written_and_corpus_document_type_as_the_crate_did_at_each_protocol_version() {
    let mut cases = written_cases();
    cases.extend(corpus_cases());
    for platform_version in protocol_versions_through_14() {
        let tally = assert_no_differences_at(&cases, platform_version);
        assert!(
            tally.checked > 1000,
            "protocol version {}: {tally:?}",
            platform_version.protocol_version
        );
    }
}

/// Keywords of JSON Schema a generated change adds or renames to, beside the keys of a
/// document schema: the root of a document schema is open under meta-schema v0, and a
/// property's schema holds more of them than the document types written here use.
const JSON_SCHEMA_KEYS: [&str; 44] = [
    "allOf",
    "anyOf",
    "oneOf",
    "not",
    "if",
    "then",
    "else",
    "properties",
    "patternProperties",
    "additionalProperties",
    "unevaluatedProperties",
    "propertyNames",
    "dependentRequired",
    "dependentSchemas",
    "dependencies",
    "required",
    "items",
    "prefixItems",
    "additionalItems",
    "contains",
    "minContains",
    "maxContains",
    "enum",
    "const",
    "type",
    "pattern",
    "format",
    "minLength",
    "maxLength",
    "minimum",
    "maximum",
    "multipleOf",
    "minItems",
    "maxItems",
    "uniqueItems",
    "minProperties",
    "maxProperties",
    "$id",
    "$anchor",
    "$comment",
    "$vocabulary",
    "title",
    "examples",
    "definitions",
];

/// The values of [`protocol_14_values`], with schemas and lists of schemas generated as the
/// tests of `legacy_schema` generate them, none referring to the root.
fn open_values(rng: &mut StdRng) -> Vec<JsonValue> {
    let mut values = protocol_14_values();
    for round in 0..120 {
        let with_unevaluated = round % 2 == 0;
        let schema = schema_at_the_root(rng, 2, true, with_unevaluated);
        values.push(match round % 4 {
            0 => json!([schema]),
            1 => json!({ "a": schema }),
            _ => schema,
        });
    }
    values.extend([
        json!([]),
        json!(["a", "a"]),
        json!("a#b"),
        json!(-1),
        json!(2.0),
    ]);
    values
}

#[test]
fn should_check_generated_document_types_as_the_crate_did_at_each_protocol_version() {
    with_a_large_stack(|| {
        let mut keys = protocol_14_keys();
        keys.extend(JSON_SCHEMA_KEYS);
        let written = written_cases();
        let mut refused = 0;
        let mut admitted = 0;
        for platform_version in protocol_versions_through_14() {
            let mut rng = StdRng::seed_from_u64(u64::from(platform_version.protocol_version));
            let values = open_values(&mut rng);
            let cases: Vec<Case> = written
                .iter()
                .flat_map(|case| {
                    (0..campaign(40))
                        .map(|_| mutated_with_keys(case, &mut rng, &values, &keys))
                        .collect::<Vec<_>>()
                })
                .collect();
            let tally = assert_no_differences_at(&cases, platform_version);
            refused += tally.refused;
            admitted += tally.admitted;
        }
        eprintln!("generated document types: {admitted} admitted, {refused} refused");
        assert!(refused > 1000, "{refused} refused");
        assert!(admitted > 100, "{admitted} admitted");
    });
}

/// The number of generated cases of a test, times `CRATE_PARITY_CAMPAIGN` for a longer run.
fn campaign(cases: usize) -> usize {
    cases
        * std::env::var("CRATE_PARITY_CAMPAIGN")
            .ok()
            .and_then(|times| times.parse().ok())
            .unwrap_or(1)
}

// ---- documents, held to their type's schema ----

/// What the schema check of a document came to, through the crate and in Platform's own code.
fn document_outcome(result: Result<SimpleConsensusValidationResult, ProtocolError>) -> Outcome {
    match result {
        Ok(result) => match result.errors.first() {
            None => Outcome::Admitted,
            Some(error) => Outcome::Refused(error.code()),
        },
        Err(ProtocolError::ConsensusError(error)) => Outcome::Refused(error.code()),
        Err(other) => Outcome::Failed(format!("{other:?}").chars().take(200).collect()),
    }
}

/// The contract holding `case`'s document type alone, built without validation at
/// `platform_version`, as a node reads one back from state; `None` where it does not build.
fn contract_read_back(case: &Case, platform_version: &PlatformVersion) -> Option<DataContract> {
    contract_built(case, false, platform_version)
}

/// The contract holding `case`'s document type alone, built with full validation at
/// `platform_version` in Platform's own code, as registration builds one: its document type
/// keeps the schema as registration compiled it. `None` where registration refuses it.
fn contract_registered(case: &Case, platform_version: &PlatformVersion) -> Option<DataContract> {
    crate_reference::natively(|| contract_built(case, true, platform_version))
}

fn contract_built(
    case: &Case,
    full_validation: bool,
    platform_version: &PlatformVersion,
) -> Option<DataContract> {
    let schema_defs = case.schema_defs()?;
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
    DataContract::try_from_platform_versioned(
        format,
        full_validation,
        &mut vec![],
        platform_version,
    )
    .ok()
}

/// A value a property schema might admit, read off its `type`, its `enum` or `const`, and its
/// bounds, to a depth of `depth`.
fn likely_value(schema: &JsonValue, rng: &mut StdRng, depth: usize) -> JsonValue {
    if let Some(allowed) = schema.get("enum").and_then(JsonValue::as_array) {
        if !allowed.is_empty() && rng.gen_bool(0.8) {
            return allowed[rng.gen_range(0..allowed.len())].clone();
        }
    }
    if let Some(constant) = schema.get("const") {
        if rng.gen_bool(0.8) {
            return constant.clone();
        }
    }
    let count = |keyword: &str, otherwise: u64| {
        schema
            .get(keyword)
            .and_then(JsonValue::as_u64)
            .unwrap_or(otherwise)
            .min(40)
    };
    match schema.get("type").and_then(JsonValue::as_str) {
        Some("string") => {
            let length = rng.gen_range(
                count("minLength", 0)..=count("maxLength", 6).max(count("minLength", 0)),
            );
            let alphabet = ["a", "b", "Z", "0", "-", ".", "é", "_", "@", " "];
            json!((0..length)
                .map(|_| alphabet[rng.gen_range(0..alphabet.len())])
                .collect::<String>())
        }
        Some("integer") => {
            let least = schema
                .get("minimum")
                .and_then(JsonValue::as_i64)
                .unwrap_or(0);
            let most = schema
                .get("maximum")
                .and_then(JsonValue::as_i64)
                .unwrap_or(least.saturating_add(100));
            json!(rng.gen_range(least.min(most)..=most.max(least)))
        }
        Some("number") => json!(rng.gen_range(-10.0..10.0)),
        Some("boolean") => json!(rng.gen_bool(0.5)),
        Some("array") => {
            let length = rng
                .gen_range(count("minItems", 0)..=count("maxItems", 4).max(count("minItems", 0)));
            if schema.get("byteArray").is_some() {
                json!((0..length)
                    .map(|_| rng.gen_range(0..=255))
                    .collect::<Vec<u32>>())
            } else {
                let items = schema.get("items").cloned().unwrap_or(json!({}));
                JsonValue::Array(
                    (0..length)
                        .map(|_| {
                            if depth == 0 {
                                JsonValue::Null
                            } else {
                                likely_value(&items, rng, depth - 1)
                            }
                        })
                        .collect(),
                )
            }
        }
        Some("object") => likely_document(schema, rng, depth),
        _ => generated_instance(rng, 1),
    }
}

/// An object the object schema `schema` might admit: each required property and most of the
/// others, each with a value its schema might admit.
fn likely_document(schema: &JsonValue, rng: &mut StdRng, depth: usize) -> JsonValue {
    let required: Vec<&str> = schema
        .get("required")
        .and_then(JsonValue::as_array)
        .map(|names| names.iter().filter_map(JsonValue::as_str).collect())
        .unwrap_or_default();
    let mut document = JsonMap::new();
    for (name, property) in schema
        .get("properties")
        .and_then(JsonValue::as_object)
        .into_iter()
        .flatten()
    {
        if required.contains(&name.as_str()) || rng.gen_bool(0.7) {
            let value = if depth == 0 {
                JsonValue::Null
            } else {
                likely_value(property, rng, depth - 1)
            };
            document.insert(name.clone(), value);
        }
    }
    JsonValue::Object(document)
}

/// `document` with one change that may make it break its schema: a property dropped, one
/// added, or a value somewhere in it replaced.
fn changed_document(document: &JsonValue, rng: &mut StdRng) -> JsonValue {
    let mut changed = document.clone();
    if let JsonValue::Object(map) = &mut changed {
        match rng.gen_range(0..4) {
            0 if !map.is_empty() => {
                let name = map
                    .keys()
                    .nth(rng.gen_range(0..map.len()))
                    .cloned()
                    .unwrap_or_default();
                map.remove(&name);
            }
            1 => {
                map.insert("unknown".to_string(), generated_instance(rng, 1));
            }
            _ if !map.is_empty() => {
                let name = map
                    .keys()
                    .nth(rng.gen_range(0..map.len()))
                    .cloned()
                    .unwrap_or_default();
                let replaced = match map.get(&name) {
                    Some(nested @ JsonValue::Object(_)) if rng.gen_bool(0.5) => {
                        changed_document(nested, rng)
                    }
                    Some(JsonValue::Array(items)) if rng.gen_bool(0.5) => {
                        let mut items = items.clone();
                        items.push(generated_instance(rng, 1));
                        JsonValue::Array(items)
                    }
                    _ => generated_instance(rng, 2),
                };
                map.insert(name, replaced);
            }
            _ => {}
        }
    }
    changed
}

/// The documents `documents`, each held to the document type of `contract` named `name`
/// through the crate and in Platform's own code: every difference, and how many the crate
/// admitted and refused. `registered` is whether `contract` is one full validation built,
/// whose type keeps the schema as registration compiled it: the crate then holds a document
/// to the schema compiled that way too.
#[allow(clippy::too_many_arguments)]
fn document_differences(
    origin: &str,
    contract: &DataContract,
    registered: bool,
    name: &str,
    documents: &[JsonValue],
    platform_version: &PlatformVersion,
    admitted: &mut usize,
    refused: &mut usize,
) -> Vec<String> {
    let mut found = Vec::new();
    for document in documents {
        let held = |through_the_crate: bool| {
            let _crate = through_the_crate.then(crate_reference::select);
            let _as_registered = registered.then(crate_reference::as_registered);
            document_outcome(contract.validate_document_properties(
                name,
                Value::from(document.clone()),
                &DocumentSystemValues::default(),
                platform_version,
            ))
        };
        let expected = held(true);
        let actual = held(false);
        match &expected {
            Outcome::Admitted => *admitted += 1,
            _ => *refused += 1,
        }
        if expected != actual {
            found.push(format!(
                "{origin} at protocol version {}{}: {document} gives {actual:?} where the crate \
                 gave {expected:?}",
                platform_version.protocol_version,
                if registered { ", as registered" } else { "" }
            ));
        }
    }
    found
}

fn assert_none(found: &[String]) {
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
}

/// Every document type the networks hold and every one written here, read back at each
/// protocol version through 14 that builds it, with documents its schema might admit and
/// changes of them.
#[test]
fn should_hold_documents_to_every_written_and_corpus_document_type_as_the_crate_did() {
    let mut cases = written_cases();
    cases.extend(corpus_cases());
    let mut admitted = 0;
    let mut refused = 0;
    let mut built = 0;
    let mut registered = 0;
    let mut found = Vec::new();
    for platform_version in protocol_versions_through_14() {
        let mut rng = StdRng::seed_from_u64(1400 + u64::from(platform_version.protocol_version));
        for case in &cases {
            let Some(contract) = contract_read_back(case, platform_version) else {
                continue;
            };
            built += 1;
            let mut documents = Vec::new();
            for _ in 0..campaign(6) {
                let likely = likely_document(&case.schema, &mut rng, 4);
                documents.push(changed_document(&likely, &mut rng));
                documents.push(likely);
            }
            documents.push(generated_instance(&mut rng, 3));
            found.extend(document_differences(
                &case.origin,
                &contract,
                false,
                &case.name,
                &documents,
                platform_version,
                &mut admitted,
                &mut refused,
            ));
            // On the type registration builds, which keeps the schema as it compiled it
            if let Some(contract) = contract_registered(case, platform_version) {
                registered += 1;
                found.extend(document_differences(
                    &case.origin,
                    &contract,
                    true,
                    &case.name,
                    &documents,
                    platform_version,
                    &mut admitted,
                    &mut refused,
                ));
            }
        }
    }
    assert_none(&found);
    eprintln!(
        "corpus documents: {built} contracts built, {registered} of them registered too, \
         {admitted} admitted, {refused} refused"
    );
    assert!(built > 2000, "{built} contracts built");
    assert!(registered > 500, "{registered} contracts registered");
    assert!(admitted > 5000, "{admitted} documents admitted");
    assert!(refused > 5000, "{refused} documents refused");
}

/// A document type whose schema holds what a schema may hold through protocol version 14
/// beyond what the typed validation schema of protocol version 15 holds: properties with
/// generated keywords beside their type, generated keywords at the root, and definitions.
fn generated_document_type(rng: &mut StdRng) -> Case {
    let with_unevaluated = rng.gen_bool(0.4);
    let mut properties = JsonMap::new();
    for position in 0..rng.gen_range(1..4) {
        let mut property = match schema_below_a_member(rng, 2, with_unevaluated) {
            JsonValue::Object(property) => property,
            _ => JsonMap::new(),
        };
        match rng.gen_range(0..6) {
            0 => {
                property.insert("type".into(), json!("integer"));
            }
            1 => {
                property.insert("type".into(), json!("number"));
            }
            2 => {
                property.insert("type".into(), json!("boolean"));
            }
            3 => {
                property.insert("type".into(), json!("array"));
                property.insert("byteArray".into(), json!(true));
                property.insert("maxItems".into(), json!(8));
            }
            4 => {
                property.insert("type".into(), json!("object"));
                property.insert(
                    "properties".into(),
                    json!({ "inner": { "type": "string", "maxLength": 8, "position": 0 } }),
                );
                property.insert("additionalProperties".into(), json!(false));
            }
            _ => {
                property.insert("type".into(), json!("string"));
                property.entry("maxLength").or_insert(json!(12));
            }
        }
        property.insert("position".into(), json!(position));
        properties.insert(
            ["a", "b", "c"][position].to_string(),
            JsonValue::Object(property),
        );
    }
    let mut schema = match schema_at_the_root(rng, 2, false, with_unevaluated) {
        JsonValue::Object(root) if rng.gen_bool(0.6) => root,
        _ => JsonMap::new(),
    };
    for parsed in [
        "$id",
        "required",
        "items",
        "prefixItems",
        "additionalItems",
        "contains",
    ] {
        schema.remove(parsed);
    }
    schema.insert("type".into(), json!("object"));
    schema.insert("properties".into(), JsonValue::Object(properties));
    schema.insert("additionalProperties".into(), json!(false));
    let mut case = written_cases()
        .into_iter()
        .next()
        .expect("expected a written case");
    case.schema = JsonValue::Object(schema);
    case.defs = rng.gen_bool(0.5).then(|| {
        json!({
            "x": schema_at_the_root(rng, 2, true, with_unevaluated),
            "y": schema_at_the_root(rng, 2, true, with_unevaluated),
        })
    });
    case.origin = "generated document type".to_string();
    case
}

/// Generated document types of every protocol version through 14, as far as each builds them
/// without validation, with generated documents. Their schemas hold `allOf`, `anyOf`, `oneOf`,
/// `not`, `if`, `patternProperties`, `unevaluatedProperties`, references and the rest, at the
/// root and in a property.
#[test]
fn should_hold_documents_to_generated_document_types_as_the_crate_did() {
    with_a_large_stack(|| {
        let mut admitted = 0;
        let mut refused = 0;
        let mut built = 0;
        let mut registered = 0;
        let mut found = Vec::new();
        for platform_version in protocol_versions_through_14() {
            let mut rng =
                StdRng::seed_from_u64(2800 + u64::from(platform_version.protocol_version));
            for _ in 0..campaign(600) {
                let case = generated_document_type(&mut rng);
                let Some(contract) = contract_read_back(&case, platform_version) else {
                    continue;
                };
                if contract.document_type_for_name(&case.name).is_err() {
                    continue;
                }
                built += 1;
                let mut documents = Vec::new();
                for _ in 0..4 {
                    let likely = likely_document(&case.schema, &mut rng, 3);
                    documents.push(changed_document(&likely, &mut rng));
                    documents.push(likely);
                }
                let origin = format!("{} {}", case.origin, case.schema);
                found.extend(document_differences(
                    &origin,
                    &contract,
                    false,
                    &case.name,
                    &documents,
                    platform_version,
                    &mut admitted,
                    &mut refused,
                ));
                if let Some(contract) = contract_registered(&case, platform_version) {
                    registered += 1;
                    found.extend(document_differences(
                        &origin,
                        &contract,
                        true,
                        &case.name,
                        &documents,
                        platform_version,
                        &mut admitted,
                        &mut refused,
                    ));
                }
            }
        }
        assert_none(&found);
        eprintln!(
            "generated documents: {built} document types built, {registered} of them \
             registered too, {admitted} admitted, {refused} refused"
        );
        assert!(built > 1000, "{built} document types built");
        assert!(admitted > 500, "{admitted} documents admitted");
        assert!(refused > 2000, "{refused} documents refused");
    });
}

/// A document checked on the very type registration built is held to the schema as
/// registration compiled it, with patterns under the size limit of registration; one checked
/// on a clone of the type, or on the type read back from state, to the schema compiled under
/// the `regex` crate's default limit. A `format: regex` value, and a pattern a reference
/// reaches, of a size between the two limits tell the two apart.
#[test]
fn should_hold_a_document_to_the_schema_as_registration_compiled_it_on_the_type_it_built() {
    // Compiles under the default limit, not under registration's
    let between = "^\\p{L}{175}$";
    let mut by_format = written_cases()
        .into_iter()
        .next()
        .expect("expected a written case");
    by_format.schema = json!({
        "type": "object",
        "properties": {
            "p": { "type": "string", "format": "regex", "maxLength": 64, "position": 0 },
        },
        "additionalProperties": false,
    });
    by_format.defs = None;
    by_format.origin = "format: regex".to_string();
    let mut by_reference = by_format.clone();
    by_reference.schema = json!({
        "type": "object",
        "properties": {
            "p": { "$ref": "#/$defs/held", "position": 0 },
        },
        "additionalProperties": false,
    });
    by_reference.defs = Some(json!({
        "held": { "type": "string", "pattern": between, "maxLength": 300 },
    }));
    by_reference.origin = "a pattern a reference reaches".to_string();
    // Of each: a document only the lower limit refuses
    let cases = [
        (by_format, json!({ "p": between })),
        (by_reference, json!({ "p": "é".repeat(175) })),
    ];
    // How many registered types were compared, for each of the two cases
    let mut compared = BTreeMap::new();
    for platform_version in protocol_versions_through_14() {
        for (case, document) in &cases {
            let Some(registered) = contract_registered(case, platform_version) else {
                continue;
            };
            let read_back = contract_read_back(case, platform_version)
                .expect("expected a registered contract to build");
            let cloned = registered.clone();
            let held = |contract: &DataContract| {
                document_outcome(contract.validate_document_properties(
                    &case.name,
                    Value::from(document.clone()),
                    &DocumentSystemValues::default(),
                    platform_version,
                ))
            };
            let origin = &case.origin;
            assert!(
                matches!(held(&registered), Outcome::Refused(_)),
                "{origin}: on the type registration built"
            );
            assert_eq!(held(&read_back), Outcome::Admitted, "{origin}: read back");
            assert_eq!(held(&cloned), Outcome::Admitted, "{origin}: cloned");
            // And the crate decided each the same
            for (contract, as_registered) in [(&registered, true), (&read_back, false)] {
                let found = document_differences(
                    origin,
                    contract,
                    as_registered,
                    &case.name,
                    std::slice::from_ref(document),
                    platform_version,
                    &mut 0,
                    &mut 0,
                );
                assert_none(&found);
            }
            *compared.entry(case.origin.as_str()).or_insert(0_usize) += 1;
        }
    }
    for (case, _) in &cases {
        assert!(
            compared.contains_key(case.origin.as_str()),
            "{}: registered at no protocol version, so nothing was compared",
            case.origin
        );
    }
}

/// A document type whose schema holds, `levels` deep, a schema two references lead to at
/// every level, read for the unevaluated properties of an object: beneath a property
/// (`in_definitions` false), where the keywords of a `contains` are open to it and a second
/// property refers into them, or among the contract's definitions, which a property refers
/// to. With `resets`, every schema of it also holds a reference to a value that is no
/// schema, under a keyword nothing reads.
fn shared_target_case(levels: usize, in_definitions: bool, resets: bool) -> Case {
    let at = |name: &str| match in_definitions {
        true => format!("#/$defs/{name}"),
        false => format!("#/properties/q/contains/$defs/{name}"),
    };
    let with_reset = |mut schema: JsonValue| {
        if resets {
            schema["x"] = json!({ "$ref": "#/$schema" });
        }
        schema
    };
    let mut definitions = JsonMap::new();
    definitions.insert(
        "l0".into(),
        with_reset(json!({ "properties": { "a": {} } })),
    );
    for level in 1..=levels {
        let below = json!({ "$ref": at(&format!("l{}", level - 1)) });
        definitions.insert(
            format!("l{level}"),
            with_reset(json!({ "allOf": [below.clone(), below] })),
        );
    }
    let object = |definitions: Option<JsonValue>| {
        let mut object = json!({
            "type": "object",
            "properties": { "a": { "type": "integer", "position": 0 } },
            "additionalProperties": false,
            "allOf": [{ "$ref": at(&format!("l{levels}")), "unevaluatedProperties": false }],
        });
        if let Some(definitions) = definitions {
            object["$defs"] = definitions;
        }
        object
    };
    let mut case = written_cases()
        .into_iter()
        .next()
        .expect("expected a written case");
    if in_definitions {
        definitions.insert("top".into(), object(None));
        case.schema = json!({
            "type": "object",
            "properties": { "p": { "$ref": "#/$defs/top", "position": 0 } },
            "additionalProperties": false,
        });
        case.defs = Some(JsonValue::Object(definitions));
    } else {
        case.schema = json!({
            "type": "object",
            "properties": {
                "q": {
                    "type": "array",
                    "byteArray": true,
                    "maxItems": 8,
                    "contains": object(Some(JsonValue::Object(definitions))),
                    "position": 0,
                },
                "p": { "$ref": "#/properties/q/contains", "position": 1 },
            },
            "additionalProperties": false,
        });
        case.defs = None;
    }
    case.origin = format!("a schema two references lead to, {levels} levels deep");
    case
}

/// Registration at protocol version 14 refuses a schema two references lead to, whatever
/// else its schema holds: no registered document type of that version is checked through a
/// schema reached more than one way. Beneath a property and among the definitions, 2, 4 and
/// 24 levels deep, with and without a reference to a value that is no schema between the
/// two, in Platform's own code as through the crate.
#[test]
fn should_refuse_a_schema_two_references_lead_to_at_protocol_version_14() {
    let invalid_reference = Outcome::Refused(10207);
    for levels in [2, 4, 24] {
        for in_definitions in [false, true] {
            for resets in [false, true] {
                let case = shared_target_case(levels, in_definitions, resets);
                for through_the_crate in [false, true] {
                    let (registered, _) =
                        contract_registration(&case, through_the_crate, protocol_14())
                            .expect("expected definitions");
                    assert_eq!(
                        registered, invalid_reference,
                        "{}, in the definitions: {in_definitions}, resets: {resets}, through \
                         the crate: {through_the_crate}",
                        case.origin
                    );
                }
            }
        }
    }
}
