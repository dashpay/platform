//! Holds [`LegacySchema`] to the `jsonschema` crate it decides as: every schema here is
//! compiled by both and every value checked by both, and the two must agree on whether the
//! schema compiles and on whether the value follows it. The tests of what this code decides
//! by a rule of its own say so, and compare nothing: the order of several `dependentSchemas`
//! beside an `unevaluatedProperties`, a check that reaches itself, and a check past the
//! bounds of this code.

use super::compile::stored_meta_schemas;
use super::evaluate::{MAX_DEPTH, MEMO_CAP};
use super::root_keys::read_root_keywords;
use super::{CutShort, LegacySchema, Violation, REGISTRATION_PATTERN_SIZE_LIMIT};
use crate::consensus::basic::json_schema_error::JsonSchemaError;
use crate::validation::crate_reference::byte_array_keyword::ByteArrayKeyword;
use jsonschema::{Draft, JSONSchema, RegexEngine, RegexOptions};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde_json::{json, Map as JsonMap, Value as JsonValue};
use std::cell::Cell;

/// `schema` compiled by the crate as protocol versions 1 to 14 compiled a document schema,
/// its patterns under `pattern_size_limit`.
fn crate_compiled(schema: &JsonValue, pattern_size_limit: Option<usize>) -> Option<JSONSchema> {
    JSONSchema::options()
        .with_meta_schemas()
        .with_patterns_regex_engine(RegexEngine::Regex(RegexOptions {
            size_limit: pattern_size_limit,
            ..Default::default()
        }))
        .should_ignore_unknown_formats(false)
        .should_validate_formats(true)
        .with_draft(Draft::Draft202012)
        .with_keyword("byteArray", |_, _, _| Ok(Box::new(ByteArrayKeyword)))
        .compile(schema)
        .ok()
}

/// Compiles `schema` both ways and checks each of `instances` both ways; panics where the
/// two differ. Returns whether the schema compiled.
fn assert_decided_alike(
    schema: &JsonValue,
    instances: &[JsonValue],
    pattern_size_limit: Option<usize>,
) -> bool {
    admitted_alike(schema, instances, pattern_size_limit).is_some()
}

/// [`assert_decided_alike`], returning how many of `instances` the schema admits, or `None`
/// when it does not compile.
fn admitted_alike(
    schema: &JsonValue,
    instances: &[JsonValue],
    pattern_size_limit: Option<usize>,
) -> Option<usize> {
    let theirs = crate_compiled(schema, pattern_size_limit);
    let ours = LegacySchema::compile(schema.clone(), pattern_size_limit);
    assert_eq!(
        theirs.is_some(),
        ours.is_ok(),
        "compiling {schema}: the crate {}, this {:?}",
        if theirs.is_some() {
            "compiles it"
        } else {
            "refuses it"
        },
        ours.as_ref().err()
    );
    let (Some(theirs), Ok(ours)) = (theirs, ours) else {
        return None;
    };
    let mut admitted = 0;
    for instance in instances {
        let reported = theirs
            .validate(instance)
            .map_err(|mut errors| errors.next().map(JsonSchemaError::from));
        let expected = reported.is_ok();
        admitted += usize::from(expected);
        let decided = ours.validate(instance);
        assert_eq!(
            expected,
            decided.is_ok(),
            "{instance} against {schema}: the crate {}, this {decided:?}",
            if expected { "admits it" } else { "refuses it" }
        );
        if let (Err(Some(theirs)), Err(ours)) = (reported, decided) {
            report_alike(schema, instance, theirs, ours);
        }
    }
    Some(admitted)
}

/// How what this code reports of the values a thread refused compares with the first error
/// the crate reported of each.
#[derive(Clone, Copy, Default)]
struct Reported {
    /// The refused values compared.
    refused: usize,
    /// Those of them reported under the same keyword at the same place in the value, where
    /// every field of the error is held to the crate's.
    alike: usize,
    /// Those of them refused for a schema a reference names that does not compile, where the
    /// crate reported its own error of compiling that schema, which is not repeated.
    of_a_schema: usize,
}

thread_local! {
    static REPORTED: Cell<Reported> = const {
        Cell::new(Reported {
            refused: 0,
            alike: 0,
            of_a_schema: 0,
        })
    };
}

/// Holds what this code reports of `instance`, which `schema` refuses, to the first error the
/// crate reported: where the two name the same keyword at the same place in the value, the
/// summary, the place in the schema, what the keyword allows and the property named are the
/// same.
fn report_alike(
    schema: &JsonValue,
    instance: &JsonValue,
    theirs: JsonSchemaError,
    ours: Violation,
) {
    let mut reported = REPORTED.get();
    reported.refused += 1;
    if ours.of_a_schema {
        reported.of_a_schema += 1;
    } else {
        let ours = JsonSchemaError::from(ours);
        if theirs.keyword() == ours.keyword() && theirs.instance_path() == ours.instance_path() {
            assert_eq!(theirs, ours, "{instance} against {schema}");
            reported.alike += 1;
        }
    }
    REPORTED.set(reported);
}

const NAMES: [&str; 5] = ["a", "b", "c", "ab", "$x"];

const TEXTS: [&str; 22] = [
    "",
    "a",
    "ab",
    "abc",
    "b",
    "é",
    "aé日",
    "2020-01-31",
    "2020-1-31",
    "2020-01-31T10:20:30Z",
    "a@b",
    ".a@b",
    "host.name",
    "-host",
    "127.0.0.1",
    "027.0.0.1",
    "::1",
    "^a(",
    "\\d+",
    "http://x.y/z",
    "12:00:00Z",
    "x y",
];

const PATTERNS: [&str; 12] = [
    "^a", "b$", "\\d+", "(?=a)", "(", "[a-z]{2}", "\\cA", "\\w\\s", "^.*$", "é", "\\$", "a{1,2}",
];

const FORMATS: [&str; 12] = [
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
    "uuid",
    "uri-reference",
];

const TYPES: [&str; 8] = [
    "array", "boolean", "integer", "null", "number", "object", "string", "integr",
];

fn number(rng: &mut StdRng) -> JsonValue {
    match rng.gen_range(0..18) {
        0 => json!(0),
        1 => json!(1),
        2 => json!(2),
        3 => json!(-1),
        4 => json!(255),
        5 => json!(256),
        6 => json!(9007199254740993_u64),
        7 => json!(u64::MAX),
        8 => json!(i64::MIN),
        9 => json!(0.0),
        10 => json!(-0.0),
        11 => json!(1.0),
        12 => json!(1.5),
        13 => json!(0.1),
        14 => json!(0.3),
        15 => json!(1e300),
        16 => json!(2.0),
        _ => json!(3),
    }
}

fn scalar(rng: &mut StdRng) -> JsonValue {
    match rng.gen_range(0..8) {
        0 => JsonValue::Null,
        1 => json!(true),
        2 => json!(false),
        3..=4 => number(rng),
        _ => json!(TEXTS[rng.gen_range(0..TEXTS.len())]),
    }
}

/// A value to check. A long list holds no `-0.0`: how a list past 15 items tells it from `0.0`
/// is held by the tests of the uniqueness check itself.
pub(crate) fn instance(rng: &mut StdRng, depth: usize) -> JsonValue {
    if depth == 0 {
        return scalar(rng);
    }
    match rng.gen_range(0..10) {
        0..=3 => scalar(rng),
        4..=6 => {
            let mut map = JsonMap::new();
            for _ in 0..rng.gen_range(0..4) {
                map.insert(
                    NAMES[rng.gen_range(0..NAMES.len())].to_string(),
                    instance(rng, depth - 1),
                );
            }
            JsonValue::Object(map)
        }
        7 => {
            // Past the length the crate compares pairwise up to
            let length = rng.gen_range(16..19);
            let repeats = rng.gen_bool(0.5);
            let mut items: Vec<JsonValue> = (0..length)
                .map(|index| match index % 4 {
                    0 => json!(index),
                    1 => json!(index as f64 + 0.5),
                    2 => json!(format!("s{index}")),
                    _ => json!({ "a": index, "b": [index] }),
                })
                .collect();
            if repeats {
                let from = rng.gen_range(0..length);
                let to = rng.gen_range(0..length);
                items[to] = match (&items[from], rng.gen_bool(0.3)) {
                    // The same value in the other reading
                    (JsonValue::Number(number), true) if number.is_u64() => {
                        json!(number.as_u64().unwrap_or_default() as f64)
                    }
                    (item, _) => item.clone(),
                };
            }
            JsonValue::Array(items)
        }
        _ => JsonValue::Array(
            (0..rng.gen_range(0..5))
                .map(|_| instance(rng, depth - 1))
                .collect(),
        ),
    }
}

/// Where a schema being made sits, for what it may refer to: no reference made here leads
/// back to where it is made without passing to a member of the value. Such a schema has its
/// own test.
#[derive(Clone, Copy)]
struct Place {
    tier: Tier,
    depth: usize,
    /// Whether a keyword that passes to a member of the value lies between the schema `#`
    /// names and here.
    passed_to_a_member: bool,
    in_definitions: bool,
    /// Whether the schema may hold `unevaluatedProperties`, which is compiled through every
    /// reference beside it: such a schema refers to its definitions from outside them alone,
    /// and never to its root, so that no reference leads back to where it is made.
    with_unevaluated: bool,
}

/// What a schema may refer to, so that no reference leads back to where it is made: a schema
/// of the root or of its definitions `x` and `y` refers to any tier; a schema named by an
/// `$id` ([`MIDDLE_IDS`]) refers to the last tier alone, also by references relative to its
/// own name; a schema of the last tier ([`LAST_IDS`]) refers to nothing in the schema.
#[derive(Clone, Copy, PartialEq)]
enum Tier {
    Open,
    Middle,
    Last,
}

/// The `$id`s of the schemas of the middle tier, and the references that name them.
const MIDDLE_IDS: [&str; 3] = ["mid/", "midfile", "http://example.com/mid/"];

/// The `$id`s of the schemas of the last tier.
const LAST_IDS: [&str; 5] = [
    "leaf",
    "mid/leaf",
    "mid/mid/leaf",
    "http://example.com/mid/leaf",
    "http://example.com/mid/mid/leaf",
];

/// References to a schema of the last tier: by a name relative to the base URI they are
/// made under, by a URL, and by a pointer within the schema that base URI names.
const TO_THE_LAST: [&str; 6] = [
    "leaf",
    "mid/leaf",
    "#/$defs/l",
    "http://example.com/mid/leaf",
    "mid/#/$defs/l",
    "../leaf",
];

impl Place {
    fn below(self) -> Self {
        Self {
            depth: self.depth.saturating_sub(1),
            ..self
        }
    }

    fn at_a_member(self) -> Self {
        Self {
            depth: self.depth.saturating_sub(1),
            passed_to_a_member: true,
            ..self
        }
    }
}

fn count_value(rng: &mut StdRng) -> JsonValue {
    match rng.gen_range(0..12) {
        0 => json!(2.0),
        1 => json!(-1),
        2 => json!("1"),
        3 => json!(1.5),
        n => json!(n % 4),
    }
}

fn names(rng: &mut StdRng) -> JsonValue {
    let mut names: Vec<JsonValue> = (0..rng.gen_range(0..3))
        .map(|_| json!(NAMES[rng.gen_range(0..NAMES.len())]))
        .collect();
    if rng.gen_ratio(1, 20) {
        names.push(json!(5));
    }
    JsonValue::Array(names)
}

fn schemas(rng: &mut StdRng, place: Place) -> JsonValue {
    JsonValue::Array(
        (0..rng.gen_range(0..4))
            .map(|_| schema(rng, place.below()))
            .collect(),
    )
}

fn schema_map(rng: &mut StdRng, place: Place, keys: &[&str]) -> JsonValue {
    let mut map = JsonMap::new();
    for _ in 0..rng.gen_range(0..4) {
        map.insert(
            keys[rng.gen_range(0..keys.len())].to_string(),
            schema(rng, place),
        );
    }
    JsonValue::Object(map)
}

fn reference(rng: &mut StdRng, place: Place) -> Option<JsonValue> {
    let leads_back = place.in_definitions && (place.with_unevaluated || !place.passed_to_a_member);
    let open = place.tier == Tier::Open;
    let target = match rng.gen_range(0..16) {
        0 if open
            && place.passed_to_a_member
            && !place.in_definitions
            && !place.with_unevaluated =>
        {
            "#"
        }
        1..=3 if open && !leads_back => "#/$defs/x",
        4..=5 if open && !leads_back => "#/$defs/y",
        12 if open => match rng.gen_range(0..5) {
            0 => "#/$defs/m",
            1 => "mid/#",
            place => MIDDLE_IDS[place % MIDDLE_IDS.len()],
        },
        13..=15 if place.tier != Tier::Last => TO_THE_LAST[rng.gen_range(0..TO_THE_LAST.len())],
        12..=15 => return None,
        6 => "https://json-schema.org/draft/2020-12/meta/validation#/$defs/stringArray",
        7 => "http://json-schema.org/draft-07/schema#/definitions/nonNegativeInteger",
        8 => "#/nowhere",
        9 => "#anchor",
        10 => "other.json",
        11 => "https://json-schema.org/draft/2020-12/meta/validation#/properties/pattern",
        _ => return None,
    };
    Some(json!(target))
}

/// A schema: mostly what the crate compiles, at times a value it refuses.
fn schema(rng: &mut StdRng, place: Place) -> JsonValue {
    if place.depth == 0 || rng.gen_ratio(1, 12) {
        return match rng.gen_range(0..6) {
            0 => json!(true),
            1 => json!(false),
            2 => json!({}),
            3 => json!({ "type": TYPES[rng.gen_range(0..7)] }),
            4 => json!({ "const": scalar(rng) }),
            _ => json!({ "minimum": number(rng) }),
        };
    }
    if rng.gen_ratio(1, 60) {
        return json!(5);
    }
    let mut map = JsonMap::new();
    // An `$id` that names a document makes `#` name this object: a URL, and, where the root
    // has an `$id` of its own, a name relative to it
    let place = if rng.gen_ratio(1, 25) {
        let names_a_document = Place {
            passed_to_a_member: false,
            ..place
        };
        match rng.gen_range(0..4) {
            0 => {
                map.insert("$id".into(), json!("http://example.com/root/"));
                names_a_document
            }
            1 => {
                map.insert("$id".into(), json!("sub/"));
                names_a_document
            }
            2 => {
                map.insert("$id".into(), json!("relative"));
                names_a_document
            }
            _ => {
                map.insert("$id".into(), json!("#named"));
                place
            }
        }
    } else {
        place
    };
    for _ in 0..rng.gen_range(1..5) {
        let (keyword, value) = match rng.gen_range(0..44) {
            0 => (
                "type",
                if rng.gen_bool(0.7) {
                    json!(TYPES[rng.gen_range(0..TYPES.len())])
                } else {
                    JsonValue::Array(
                        (0..rng.gen_range(0..3))
                            .map(|_| json!(TYPES[rng.gen_range(0..7)]))
                            .collect(),
                    )
                },
            ),
            1 => (
                "enum",
                JsonValue::Array((0..rng.gen_range(0..4)).map(|_| instance(rng, 1)).collect()),
            ),
            2 => ("const", instance(rng, 1)),
            3 => ("minimum", number(rng)),
            4 => ("maximum", number(rng)),
            5 => ("exclusiveMinimum", number(rng)),
            6 => ("exclusiveMaximum", number(rng)),
            7 => (
                "multipleOf",
                match rng.gen_range(0..7) {
                    0 => json!(2),
                    1 => json!(0.1),
                    2 => json!(3.0),
                    3 => json!(0),
                    4 => json!(1e-300),
                    5 => json!("2"),
                    _ => json!(0.5),
                },
            ),
            8 => ("minLength", count_value(rng)),
            9 => ("maxLength", count_value(rng)),
            10 => ("minItems", count_value(rng)),
            11 => ("maxItems", count_value(rng)),
            12 => ("minProperties", count_value(rng)),
            13 => ("maxProperties", count_value(rng)),
            14 => ("pattern", json!(PATTERNS[rng.gen_range(0..PATTERNS.len())])),
            15 => ("format", json!(FORMATS[rng.gen_range(0..FORMATS.len())])),
            16..=18 => ("properties", schema_map(rng, place.at_a_member(), &NAMES)),
            19 => (
                "patternProperties",
                schema_map(rng, place.at_a_member(), &PATTERNS),
            ),
            20..=21 => (
                "additionalProperties",
                if rng.gen_bool(0.4) {
                    json!(rng.gen_bool(0.3))
                } else {
                    schema(rng, place.at_a_member())
                },
            ),
            22..=23 if place.with_unevaluated => (
                "unevaluatedProperties",
                if rng.gen_bool(0.6) {
                    json!(rng.gen_bool(0.2))
                } else {
                    schema(rng, place.at_a_member())
                },
            ),
            24 => (
                "propertyNames",
                if rng.gen_bool(0.2) {
                    json!(rng.gen_bool(0.5))
                } else {
                    schema(rng, place.at_a_member())
                },
            ),
            25 => ("required", names(rng)),
            26 => {
                let mut dependencies = JsonMap::new();
                for _ in 0..rng.gen_range(0..3) {
                    dependencies.insert(NAMES[rng.gen_range(0..3)].to_string(), names(rng));
                }
                ("dependentRequired", JsonValue::Object(dependencies))
            }
            // One at most: which of several evaluates a property first has its own test
            27 => {
                let mut dependencies = JsonMap::new();
                if rng.gen_bool(0.9) {
                    dependencies.insert(
                        NAMES[rng.gen_range(0..3)].to_string(),
                        schema(rng, place.below()),
                    );
                }
                ("dependentSchemas", JsonValue::Object(dependencies))
            }
            28 => {
                let mut dependencies = JsonMap::new();
                for _ in 0..rng.gen_range(0..3) {
                    dependencies.insert(
                        NAMES[rng.gen_range(0..3)].to_string(),
                        if rng.gen_bool(0.5) {
                            names(rng)
                        } else {
                            schema(rng, place.below())
                        },
                    );
                }
                ("dependencies", JsonValue::Object(dependencies))
            }
            29..=30 => (
                "items",
                match rng.gen_range(0..5) {
                    0 => schemas(rng, place.at_a_member()),
                    1 => json!(rng.gen_bool(0.5)),
                    _ => schema(rng, place.at_a_member()),
                },
            ),
            31 => ("prefixItems", schemas(rng, place.at_a_member())),
            32 => (
                "additionalItems",
                if rng.gen_bool(0.3) {
                    json!(rng.gen_bool(0.3))
                } else {
                    schema(rng, place.at_a_member())
                },
            ),
            33 => {
                if rng.gen_bool(0.4) {
                    map.insert("minContains".into(), count_value(rng));
                }
                if rng.gen_bool(0.4) {
                    map.insert("maxContains".into(), count_value(rng));
                }
                ("contains", schema(rng, place.at_a_member()))
            }
            34 => ("uniqueItems", json!(rng.gen_bool(0.8))),
            35 => ("allOf", schemas(rng, place)),
            36 => ("anyOf", schemas(rng, place)),
            37 => ("oneOf", schemas(rng, place)),
            38 => ("not", schema(rng, place.below())),
            39 => {
                if rng.gen_bool(0.7) {
                    map.insert("then".into(), schema(rng, place.below()));
                }
                if rng.gen_bool(0.5) {
                    map.insert("else".into(), schema(rng, place.below()));
                }
                ("if", schema(rng, place.below()))
            }
            40..=41 => match reference(rng, place) {
                Some(target) => ("$ref", target),
                None => ("byteArray", json!(true)),
            },
            42 => ("byteArray", json!(rng.gen_bool(0.8))),
            _ => (
                "contentMediaType",
                json!("application/x.dash.dpp.identifier"),
            ),
        };
        map.insert(keyword.to_string(), value);
    }
    JsonValue::Object(map)
}

/// A schema to set below a keyword that passes to a member of the value, in a schema whose
/// root `#` names: for the tests of what holds a document to a document type's schema.
/// `with_unevaluated` is whether the whole schema may hold `unevaluatedProperties`.
pub(crate) fn schema_below_a_member(
    rng: &mut StdRng,
    depth: usize,
    with_unevaluated: bool,
) -> JsonValue {
    schema(
        rng,
        Place {
            tier: Tier::Open,
            depth,
            passed_to_a_member: true,
            in_definitions: false,
            with_unevaluated,
        },
    )
}

/// A schema to set at the root of a schema, or among its definitions (`in_definitions`).
pub(crate) fn schema_at_the_root(
    rng: &mut StdRng,
    depth: usize,
    in_definitions: bool,
    with_unevaluated: bool,
) -> JsonValue {
    schema(
        rng,
        Place {
            tier: Tier::Open,
            depth,
            passed_to_a_member: false,
            in_definitions,
            with_unevaluated,
        },
    )
}

/// A whole schema: a root with the definitions its references name.
fn root_schema(rng: &mut StdRng) -> JsonValue {
    let place = Place {
        tier: Tier::Open,
        depth: 3,
        passed_to_a_member: false,
        in_definitions: false,
        with_unevaluated: rng.gen_bool(0.5),
    };
    let mut root = schema(rng, place);
    if let JsonValue::Object(map) = &mut root {
        if rng.gen_ratio(1, 4) {
            map.insert("$id".into(), json!("https://example.com/"));
        }
        let in_definitions = Place {
            in_definitions: true,
            ..place
        };
        // A schema of the last tier, named by an `$id` or reached by its place alone
        let last = |rng: &mut StdRng| {
            let mut last = schema(
                rng,
                Place {
                    tier: Tier::Last,
                    depth: 2,
                    ..in_definitions
                },
            );
            if let JsonValue::Object(map) = &mut last {
                if rng.gen_bool(0.7) {
                    let id = LAST_IDS[rng.gen_range(0..LAST_IDS.len())];
                    map.insert("$id".into(), json!(id));
                }
            }
            last
        };
        // A schema named by an `$id`, holding one of the last tier and referring to that tier
        let mut middle = schema(
            rng,
            Place {
                tier: Tier::Middle,
                ..in_definitions
            },
        );
        if let JsonValue::Object(map) = &mut middle {
            if rng.gen_bool(0.8) {
                let id = MIDDLE_IDS[rng.gen_range(0..MIDDLE_IDS.len())];
                map.insert("$id".into(), json!(id));
            }
            map.insert("$defs".into(), json!({ "l": last(rng) }));
        }
        map.insert(
            "$defs".into(),
            json!({
                "x": schema(rng, in_definitions),
                "y": schema(rng, in_definitions),
                "m": middle,
                "l": last(rng),
            }),
        );
    }
    root
}

/// The number of schemas [`should_decide_generated_schemas_as_the_crate_did`] makes; raised
/// for a longer run with `LEGACY_SCHEMA_CAMPAIGN`.
fn campaign(default: usize) -> usize {
    std::env::var("LEGACY_SCHEMA_CAMPAIGN")
        .ok()
        .and_then(|size| size.parse().ok())
        .unwrap_or(default)
}

#[test]
fn should_decide_generated_schemas_as_the_crate_did() {
    let mut rng = StdRng::seed_from_u64(202_012);
    let mut compiled = 0;
    let mut admitted = 0;
    let schemas = campaign(20_000);
    for round in 0..schemas {
        let schema = root_schema(&mut rng);
        let instances: Vec<JsonValue> = (0..6).map(|_| instance(&mut rng, 3)).collect();
        // As registration compiled a schema, and as a contract read back from state was
        let limit = (round % 2 == 0).then_some(REGISTRATION_PATTERN_SIZE_LIMIT);
        if let Ok(trace) = std::env::var("LEGACY_SCHEMA_TRACE") {
            std::fs::write(trace, format!("{round}\n{schema}\n{instances:?}\n"))
                .expect("expected to write the trace");
        }
        if let Some(values) = admitted_alike(&schema, &instances, limit) {
            compiled += 1;
            admitted += values;
        }
    }
    eprintln!("{schemas} schemas, {compiled} compiled, admitting {admitted} of their values");
    let reported = REPORTED.get();
    let compared = reported.refused - reported.of_a_schema;
    eprintln!(
        "{} refused values: {} refused for a schema a reference names that does not compile; of \
         the other {compared}, {} reported under the keyword and at the place the crate \
         reported first, every field of the error the same",
        reported.refused, reported.of_a_schema, reported.alike
    );
    // The rest are values an `unevaluatedProperties` refuses for a property that breaks the
    // schema evaluating it, which the crate reported and this reports the keyword for
    assert!(
        reported.alike * 100 >= compared * 99,
        "only {} of {compared} refused values reported as the crate reported them",
        reported.alike
    );
    // The generator is of use while it makes schemas of both kinds
    assert!(
        compiled * 10 > schemas,
        "only {compiled} of {schemas} schemas compiled"
    );
    assert!(
        compiled * 10 < schemas * 9,
        "{compiled} of {schemas} schemas compiled"
    );
    assert!(
        admitted * 10 > compiled * 6,
        "only {admitted} values admitted"
    );
    assert!(
        admitted * 10 < compiled * 6 * 9,
        "{admitted} values admitted"
    );
}

/// Every keyword of the root the check before the compile reads, with values of every JSON
/// type and shape.
#[test]
fn should_hold_the_root_of_a_schema_to_what_the_crate_held_it_to() {
    let mut rng = StdRng::seed_from_u64(7);
    let shapes = [
        json!(null),
        json!(true),
        json!(0),
        json!(-1),
        json!(2.0),
        json!(0.5),
        json!(-0.5),
        json!(""),
        json!("a"),
        json!("a b"),
        json!("a#b"),
        json!("#a#b"),
        json!("http://x.y/z"),
        json!("_a.b-c"),
        json!("1a"),
        json!("string"),
        json!("("),
        json!([]),
        json!([{}]),
        json!(["a"]),
        json!(["a", "a"]),
        json!(["string", "null"]),
        json!(["string", "string"]),
        json!(["a", 1]),
        json!({}),
        json!({ "a": {} }),
        json!({ "a": true }),
        json!({ "a": ["b"] }),
        json!({ "a": ["b", "b"] }),
        json!({ "a": [1] }),
        json!({ "http://x.y/z": true }),
        json!({ "http://x.y/z": 1 }),
        json!({ "(": {} }),
    ];
    for keyword in read_root_keywords().chain(["const", "default", "items", "not", "unknown"]) {
        for shape in &shapes {
            let schema = json!({ keyword: shape });
            // A `$ref` at the root can name the root: only its compile is compared
            let instances: Vec<JsonValue> = if keyword == "$ref" {
                vec![]
            } else {
                (0..3).map(|_| instance(&mut rng, 2)).collect()
            };
            assert_decided_alike(&schema, &instances, Some(REGISTRATION_PATTERN_SIZE_LIMIT));
        }
    }
    for root in [
        json!(null),
        json!(5),
        json!("a"),
        json!([]),
        json!(true),
        json!(false),
    ] {
        assert_decided_alike(&root, &[json!({}), json!(1)], None);
    }
}

#[test]
fn should_read_a_byte_array_only_where_a_value_is_reported_on() {
    let bytes = json!({ "byteArray": true });
    let cases = [
        (bytes.clone(), json!("not bytes"), false),
        (bytes.clone(), json!([0, 255]), true),
        (bytes.clone(), json!([256]), false),
        (bytes.clone(), json!([1.0]), false),
        (json!({ "allOf": [bytes] }), json!("not bytes"), false),
        (json!({ "anyOf": [bytes] }), json!("not bytes"), true),
        (json!({ "oneOf": [bytes] }), json!("not bytes"), true),
        (json!({ "not": bytes }), json!("not bytes"), false),
        (json!({ "contains": bytes }), json!(["not bytes"]), true),
        (
            json!({ "if": bytes, "then": false }),
            json!("not bytes"),
            false,
        ),
        (
            json!({ "properties": { "a": bytes } }),
            json!({ "a": 1 }),
            false,
        ),
        (json!({ "byteArray": false }), json!(1), false),
    ];
    for (schema, instance, admitted) in cases {
        assert!(assert_decided_alike(
            &schema,
            std::slice::from_ref(&instance),
            None
        ));
        let ours = LegacySchema::compile(schema.clone(), None).expect("expected it to compile");
        assert_eq!(
            ours.validate(&instance).is_ok(),
            admitted,
            "{instance} against {schema}"
        );
    }
}

/// Runs `test` on a thread with `megabytes` of stack.
fn with_stack(megabytes: usize, test: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(megabytes * 1024 * 1024)
        .spawn(test)
        .expect("expected a thread")
        .join()
        .expect("expected the test to pass");
}

/// Where the unevaluated properties of an object are compiled through its references, one
/// leading back to itself is refused with the schema.
#[test]
fn should_refuse_a_schema_whose_unevaluated_properties_are_compiled_without_end() {
    assert!(LegacySchema::compile(
        json!({ "unevaluatedProperties": false, "allOf": [{ "$ref": "#/allOf/0" }] }),
        None
    )
    .is_err());
}

#[test]
fn should_say_what_a_value_breaks_and_where() {
    let schema = LegacySchema::compile(
        json!({ "properties": { "a": { "items": { "maxLength": 1 } } } }),
        None,
    )
    .expect("expected it to compile");
    let violation = schema
        .validate(&json!({ "a": ["x", "too long"] }))
        .expect_err("expected the value to be refused");
    assert_eq!(violation.keyword, "maxLength");
    assert_eq!(violation.instance_path, "/a/1");

    let schema = LegacySchema::compile(
        json!({
            "properties": { "a": { "byteArray": true }, "b": { "enum": ["x", "y"] } },
            "required": ["a"],
            "dependentRequired": { "a": ["c"] },
            "additionalProperties": false,
        }),
        None,
    )
    .expect("expected it to compile");
    let broken = |instance: JsonValue| {
        let violation = schema
            .validate(&instance)
            .expect_err("expected the value to be refused");
        (
            violation.keyword,
            violation.instance_path,
            violation.property_name,
        )
    };
    assert_eq!(
        broken(json!({})),
        ("required".into(), "".into(), "a".into())
    );
    assert_eq!(
        broken(json!({ "a": [1, 300], "c": 1 })),
        ("maximum".into(), "/a/1".into(), "".into())
    );
    assert_eq!(
        broken(json!({ "a": [1.5], "c": 1 })),
        ("type".into(), "/a/0".into(), "".into())
    );
    assert_eq!(
        broken(json!({ "a": [], "b": "z", "c": 1 })),
        ("enum".into(), "/b".into(), "".into())
    );
    let unexpected = schema
        .validate(&json!({ "a": [], "c": 1, "d": 2 }))
        .expect_err("expected the value to be refused");
    assert_eq!(unexpected.keyword, "additionalProperties");
    assert_eq!(
        unexpected.params.get("additionalProperties"),
        Some(&json!(["c", "d"]))
    );

    // A schema an `unevaluatedProperties` read first, without noting what the value breaks of
    // it, is read again for that where the value is reported on: the `not` of the `allOf`
    let read_twice = json!({
        "additionalProperties": true,
        "unevaluatedProperties": false,
        "allOf": [{ "maxLength": 1 }, { "not": { "type": "object" } }],
    });
    let violation = LegacySchema::compile(read_twice.clone(), None)
        .expect("expected it to compile")
        .validate(&json!({ "a": 1 }))
        .expect_err("expected the value to be refused");
    assert_eq!(
        (violation.keyword.as_str(), violation.schema_path.as_str()),
        ("not", "/allOf/1/not")
    );
    // As the crate reported it, field for field
    assert!(assert_decided_alike(
        &read_twice,
        &[json!({ "a": 1 })],
        None
    ));

    // What a property's name breaks, in a schema a reference names: held by the violation
    // with its place as it lies in that schema, and reported at its place from the root
    let named = json!({
        "allOf": [{ "$ref": "#/$defs/x" }],
        "$defs": { "x": { "propertyNames": { "const": "z" } } },
    });
    let violation = LegacySchema::compile(named.clone(), None)
        .expect("expected it to compile")
        .validate(&json!({ "ab": 1 }))
        .expect_err("expected the value to be refused");
    assert_eq!(
        (
            violation.keyword.as_str(),
            violation.schema_path.as_str(),
            violation.params.get("schemaPath"),
        ),
        (
            "propertyNames",
            "/allOf/0/propertyNames/const",
            Some(&json!("/propertyNames/const")),
        )
    );
    assert!(assert_decided_alike(&named, &[json!({ "ab": 1 })], None));

    // A `contains` too few items follow, each for following two schemas of a `oneOf`: reported
    // at the least it is to hold, whatever its items broke
    let too_few = json!({
        "minContains": 2,
        "maxContains": 1,
        "contains": { "oneOf": [true, true] },
    });
    let violation = LegacySchema::compile(too_few.clone(), None)
        .expect("expected it to compile")
        .validate(&json!([1, 2]))
        .expect_err("expected the value to be refused");
    assert_eq!(
        (violation.keyword.as_str(), violation.schema_path.as_str()),
        ("contains", "/minContains")
    );
    assert!(assert_decided_alike(&too_few, &[json!([1, 2])], None));
}

/// Where the schemas of two `dependentSchemas` both say what evaluates a property, the first
/// written decides. This is the rule of this code and is held to nothing else: the case is
/// kept out of every comparison with the crate (the generator writes one dependent schema at
/// most).
#[test]
fn should_read_the_dependent_schemas_of_an_object_in_the_order_written() {
    let dependent = |first: &str, second: &str| {
        let mut schemas = JsonMap::new();
        for name in [first, second] {
            schemas.insert(
                name.to_string(),
                if name == "a" {
                    json!({ "properties": { "x": {} } })
                } else {
                    json!({})
                },
            );
        }
        LegacySchema::compile(
            json!({
                "properties": { "a": {}, "b": {} },
                "unevaluatedProperties": { "type": "integer" },
                "dependentSchemas": schemas,
            }),
            None,
        )
        .expect("expected it to compile")
    };
    let document = json!({ "a": 1, "b": 1, "x": "not an integer" });
    // `a` evaluates `x` and admits it; `b` leaves it to the unevaluated properties, which do not
    assert!(dependent("a", "b").validate(&document).is_ok());
    assert!(dependent("b", "a").validate(&document).is_err());
}

/// A pattern, a name of `patternProperties` and a `format: regex` value compile under the size
/// limit the schema is compiled under, where the schema holds them and where a reference
/// reaches them: patterns of a size on either side of each limit.
#[test]
fn should_compile_a_pattern_under_the_size_limit_of_the_schema() {
    for repeats in [150, 250, 400] {
        let pattern = format!("^\\p{{L}}{{{repeats}}}$");
        for limit in [None, Some(REGISTRATION_PATTERN_SIZE_LIMIT)] {
            let schemas = [
                json!({ "pattern": pattern }),
                json!({ "properties": { "a": { "pattern": pattern } } }),
                json!({ "patternProperties": { pattern.as_str(): {} } }),
                json!({ "properties": { "a": { "format": "regex" } } }),
                json!({
                    "$defs": { "held": { "pattern": pattern } },
                    "properties": { "a": { "$ref": "#/$defs/held" } },
                }),
            ];
            for schema in schemas {
                assert_decided_alike(
                    &schema,
                    &[
                        json!({ "a": pattern }),
                        json!({ "a": "x" }),
                        json!({}),
                        json!("x"),
                    ],
                    limit,
                );
            }
        }
    }
}

/// The patterns of the test below that the root of a schema is not held to as the crate held
/// it: the crate read a root `pattern`, and the names of a root `patternProperties`, in a
/// second dialect before it compiled them, which refuses these two forms where the compile
/// admits them, and [`root_follows_the_draft_meta_schema`] reads neither keyword. From
/// document meta-schema v1 (protocol version 12) the root of a document schema holds neither.
///
/// [`root_follows_the_draft_meta_schema`]: super::root_keys
const ROOT_PATTERNS_NOT_READ_ALIKE: [&str; 2] = ["\\b{start}a", "(?-u:a)"];

/// Patterns in the dialects a pattern may be written in, as a `pattern`, as a name of
/// `patternProperties` and as a `format: regex` value, at the root of a schema and below it.
#[test]
fn should_read_patterns_of_every_dialect_as_the_crate_did() {
    let patterns = [
        "\\<a",
        "\\b{start}a",
        "(?P<n>a)",
        "(?<n>a)",
        "\\p{Greek}",
        "\\p{Foobar}",
        "[[:alpha:]]",
        "(?x) a b",
        "\\x{41}",
        "\\x41",
        "\\u{41}",
        "\\u0041",
        "\\U00000041",
        "a{,3}",
        "a{3,}",
        "[a&&b]",
        "[a--b]",
        "[a~~b]",
        "\\Aa\\z",
        "a\\Z",
        "(?i)a",
        "(?s:.)",
        "(?U)a+",
        "\\pL",
        "\\N",
        "\\h",
        "\\e",
        "\\K",
        "\\G",
        "a++",
        "a*+",
        "(?>a)",
        "(a)\\1",
        "(?<n>a)\\k<n>",
        "(?#comment)a",
        "[\\w&&[^\\d]]",
        "\\Qab\\E",
        "\\cA",
        "\\ca",
        "\\c1",
        "(?!a)",
        "(?<=a)b",
        "(?<!a)b",
        "\\d\\D\\w\\W\\s\\S",
        "[\\d\\s]",
        "\\",
        "a\\",
        "[",
        "a]",
        "{",
        "a{",
        "a{1",
        "a{1}{2}",
        "(?",
        "\\8",
        "\\0",
        "\\07",
        "\\a\\f\\t\\n\\r\\v",
        "\\-\\#\\ \\/",
        "\\_",
        "\\y",
        "\\b\\B",
        ".",
        "",
        "^$",
        "a|",
        "|",
        "()",
        "é+",
        "[é-ü]",
        "\\p{L}+",
        "\\P{L}",
        "\\X",
        "\\R",
        "(?m)^a$",
        "(?-u:\\xFF)",
        "(?-u:a)",
        "(?u)a",
        "(?i-s:a)",
        "(?^a)",
        "a{2}?",
        "a??",
        "\\z",
    ];
    let instances = [
        json!("a"),
        json!("ab"),
        json!({ "a": 1, "ab": "a" }),
        json!(1),
    ];
    for pattern in patterns {
        for limit in [None, Some(REGISTRATION_PATTERN_SIZE_LIMIT)] {
            let mut schemas = vec![
                json!({ "properties": { "ab": { "pattern": pattern } } }),
                json!({ "additionalProperties": { "patternProperties": { pattern: false } } }),
            ];
            if !ROOT_PATTERNS_NOT_READ_ALIKE.contains(&pattern) {
                schemas.push(json!({ "pattern": pattern }));
                schemas.push(json!({ "patternProperties": { pattern: { "type": "integer" } } }));
            }
            for schema in schemas {
                assert_decided_alike(&schema, &instances, limit);
            }
            assert_decided_alike(
                &json!({ "properties": { "ab": { "format": "regex" } } }),
                &[json!({ "ab": pattern })],
                limit,
            );
        }
    }
}

/// A `const` number admits a number within `f64::EPSILON` of it, whatever the reading of
/// either; an `enum` of one number, and a number in a `const` list, only an equal one.
#[test]
fn should_compare_a_const_number_as_the_crate_did() {
    let numbers = [
        json!(0),
        json!(0.0),
        json!(-0.0),
        json!(1e-17),
        json!(-1e-17),
        json!(0.3),
        json!(0.30000000000000004),
        json!(1),
        json!(1.0),
        json!(1.0000000000000002),
        json!(9007199254740992_u64),
        json!(9007199254740993_u64),
        json!(9007199254740992.0),
        json!(u64::MAX),
        json!(18446744073709551615.0),
        json!(i64::MIN),
        json!(-9223372036854775808.0),
        json!("1"),
        json!(null),
    ];
    for constant in &numbers {
        for schema in [
            json!({ "const": constant }),
            json!({ "const": [constant] }),
            json!({ "const": { "a": constant } }),
            json!({ "enum": [constant] }),
            json!({ "enum": [constant, "other"] }),
        ] {
            let mut instances = numbers.to_vec();
            instances.extend(numbers.iter().map(|number| json!([number])));
            instances.extend(numbers.iter().map(|number| json!({ "a": number })));
            assert!(assert_decided_alike(&schema, &instances, None));
        }
    }
}

/// An object holding `unevaluatedProperties`, with keywords that evaluate a property beside
/// it: what a generated one makes of generated objects, where the object is reported on (at
/// the root, in a property, in an `allOf`) and where it is decided (in an `anyOf`, a `oneOf`,
/// a `not`, an `if`).
#[test]
fn should_evaluate_properties_as_the_crate_did() {
    fn member(rng: &mut StdRng, depth: usize) -> JsonValue {
        let mut map = JsonMap::new();
        let names = ["a", "b", "c"];
        let leaves = [
            json!({}),
            json!(true),
            json!(false),
            json!({ "type": "integer" }),
            json!({ "type": "string" }),
            json!({ "minimum": 2 }),
        ];
        let leaf = |rng: &mut StdRng| leaves[rng.gen_range(0..leaves.len())].clone();
        if rng.gen_bool(0.5) {
            let mut properties = JsonMap::new();
            for _ in 0..rng.gen_range(1..3) {
                properties.insert(names[rng.gen_range(0..3)].to_string(), leaf(rng));
            }
            map.insert("properties".into(), JsonValue::Object(properties));
        }
        if rng.gen_ratio(1, 4) {
            let pattern = ["^a", "b", "^[bc]$"][rng.gen_range(0..3)];
            map.insert("patternProperties".into(), json!({ pattern: leaf(rng) }));
        }
        if rng.gen_ratio(1, 5) {
            map.insert("additionalProperties".into(), leaf(rng));
        }
        if rng.gen_ratio(1, 3) {
            map.insert("unevaluatedProperties".into(), leaf(rng));
        }
        if rng.gen_ratio(1, 4) {
            map.insert("required".into(), json!([names[rng.gen_range(0..3)]]));
        }
        if depth > 0 {
            for combinator in ["allOf", "anyOf", "oneOf"] {
                if rng.gen_ratio(1, 4) {
                    let members: Vec<JsonValue> = (0..rng.gen_range(1..4))
                        .map(|_| {
                            if rng.gen_ratio(1, 8) {
                                json!(rng.gen_bool(0.7))
                            } else {
                                member(rng, depth - 1)
                            }
                        })
                        .collect();
                    map.insert(combinator.into(), JsonValue::Array(members));
                }
            }
            if rng.gen_ratio(1, 5) {
                map.insert("if".into(), member(rng, depth - 1));
                if rng.gen_bool(0.7) {
                    map.insert("then".into(), member(rng, depth - 1));
                }
                if rng.gen_bool(0.5) {
                    map.insert("else".into(), member(rng, depth - 1));
                }
            }
            // One at most: which of several evaluates a property first has its own test
            if rng.gen_ratio(1, 5) {
                let name = names[rng.gen_range(0..3)];
                map.insert(
                    "dependentSchemas".into(),
                    json!({ name: member(rng, depth - 1) }),
                );
            }
            if rng.gen_ratio(1, 6) {
                map.insert(
                    "$ref".into(),
                    json!(["#/$defs/x", "#/$defs/y"][rng.gen_range(0..2)]),
                );
            }
        }
        JsonValue::Object(map)
    }

    let mut rng = StdRng::seed_from_u64(2019);
    let mut admitted = 0;
    let mut compiled = 0;
    let rounds = campaign(20_000);
    for round in 0..rounds {
        let mut holder = member(&mut rng, 2);
        holder["unevaluatedProperties"] = match rng.gen_range(0..4) {
            0 => json!({ "type": "string" }),
            1 => json!({ "type": "integer" }),
            2 => json!({}),
            _ => json!(false),
        };
        // The definitions refer to nothing, so no reference leads back
        let definitions = json!({ "x": member(&mut rng, 0), "y": member(&mut rng, 0) });
        let mut schema = match round % 7 {
            0 | 1 => holder,
            2 => json!({ "properties": { "a": holder } }),
            3 => json!({ "allOf": [holder, {}] }),
            4 => json!({ "anyOf": [holder] }),
            5 => json!({ "oneOf": [holder, false] }),
            _ => json!({ "if": holder, "then": { "required": ["a"] } }),
        };
        schema["$defs"] = definitions;
        let instances: Vec<JsonValue> = (0..8)
            .map(|_| {
                let mut object = JsonMap::new();
                for name in ["a", "b", "c", "ab"] {
                    if rng.gen_bool(0.5) {
                        object.insert(
                            name.to_string(),
                            match rng.gen_range(0..4) {
                                0 => json!(1),
                                1 => json!(5),
                                2 => json!("text"),
                                _ => json!({ "a": 1, "b": "text" }),
                            },
                        );
                    }
                }
                JsonValue::Object(object)
            })
            .collect();
        if let Some(values) = admitted_alike(&schema, &instances, None) {
            compiled += 1;
            admitted += values;
        }
    }
    assert!(
        compiled * 2 > rounds,
        "only {compiled} of {rounds} schemas compiled"
    );
    assert!(
        admitted * 20 > compiled * 8,
        "only {admitted} values admitted"
    );
    assert!(
        admitted * 10 < compiled * 8 * 9,
        "{admitted} values admitted"
    );
}

/// The patterns of [`ROOT_PATTERNS_NOT_READ_ALIKE`] are forms the root of a schema is not held
/// to as the crate held it, the ones the generated patterns came upon; others of their kind
/// may differ the same way. At the root the crate refuses them as a `pattern` and as a name
/// of `patternProperties`, and this compiles them, as both compile them below the root.
#[test]
fn should_read_a_pattern_at_the_root_in_the_dialect_it_is_read_in_below_it() {
    for pattern in ROOT_PATTERNS_NOT_READ_ALIKE {
        for schema in [
            json!({ "pattern": pattern }),
            json!({ "patternProperties": { pattern: {} } }),
        ] {
            assert!(
                crate_compiled(&schema, None).is_none(),
                "the crate compiles {schema}"
            );
            assert!(
                LegacySchema::compile(schema.clone(), None).is_ok(),
                "{schema} does not compile"
            );
            // Below the root the two read it alike
            assert!(assert_decided_alike(
                &json!({ "properties": { "a": schema } }),
                &[json!({ "a": "a" }), json!({ "a": { "a": 1 } })],
                None
            ));
        }
    }
}

/// A schema named by a relative `$id`, and a relative `$ref` within it. A reference that
/// reaches the schema by its name compiles it under that name and then joins its `$id` to
/// it again, so a relative reference within it is read one folder deeper than the same
/// reference when the schema is reached by its place; without an `$id` at the root, every
/// base URI is the root's.
#[test]
fn should_read_a_relative_reference_within_a_schema_named_by_a_relative_id_as_the_crate_did() {
    let definitions = json!({
        "s": { "$id": "sub/", "$ref": "leaf" },
        "at_the_root": { "$id": "leaf", "const": "at the root" },
        "one_deep": { "$id": "sub/leaf", "const": "one deep" },
        "two_deep": { "$id": "sub/sub/leaf", "const": "two deep" },
    });
    let instances = [
        json!("at the root"),
        json!("one deep"),
        json!("two deep"),
        json!({ "a": "at the root" }),
        json!({ "a": "one deep" }),
        json!({ "a": "two deep" }),
    ];
    // Which of the three the reference within `s` reaches: by the name of `s`, by its place
    let cases = [
        (Some("https://example.com/"), "sub/", "two deep"),
        (Some("https://example.com/"), "#/$defs/s", "one deep"),
        (
            Some("https://example.com/"),
            "https://example.com/sub/",
            "two deep",
        ),
        (None, "sub/", "at the root"),
        (None, "#/$defs/s", "at the root"),
    ];
    for (id, reference, reached) in cases {
        let mut root = JsonMap::new();
        if let Some(id) = id {
            root.insert("$id".into(), json!(id));
        }
        root.insert("$defs".into(), definitions.clone());
        // At the root, below a keyword passing to a member, and where the unevaluated
        // properties of an object are compiled through the reference
        let mut direct = root.clone();
        direct.insert("$ref".into(), json!(reference));
        let mut below = root.clone();
        below.insert("properties".into(), json!({ "a": { "$ref": reference } }));
        let mut eager = root.clone();
        eager.insert("$ref".into(), json!(reference));
        eager.insert("unevaluatedProperties".into(), json!(false));
        for schema in [direct.clone(), below, eager] {
            assert!(assert_decided_alike(
                &JsonValue::Object(schema),
                &instances,
                None
            ));
        }
        let ours =
            LegacySchema::compile(JsonValue::Object(direct), None).expect("expected it to compile");
        for instance in &instances[..3] {
            assert_eq!(
                ours.validate(instance).is_ok(),
                instance == &json!(reached),
                "{instance} by {reference} under {id:?}"
            );
        }
    }
    // One value reaching the schema both ways: the reference within it is read under each
    // base URI for itself
    let both_ways = json!({
        "$id": "https://example.com/",
        "$defs": definitions,
        "properties": {
            "by_name": { "$ref": "sub/" },
            "by_place": { "$ref": "#/$defs/s" },
        },
    });
    assert!(assert_decided_alike(
        &both_ways,
        &[
            json!({ "by_name": "two deep", "by_place": "one deep" }),
            json!({ "by_place": "one deep", "by_name": "two deep" }),
            json!({ "by_name": "one deep", "by_place": "one deep" }),
            json!({ "by_name": "two deep", "by_place": "two deep" }),
        ],
        None
    ));
    let ours = LegacySchema::compile(both_ways, None).expect("expected it to compile");
    assert!(ours
        .validate(&json!({ "by_name": "two deep", "by_place": "one deep" }))
        .is_ok());
    assert!(ours
        .validate(&json!({ "by_name": "one deep", "by_place": "one deep" }))
        .is_err());

    // A reference within the schema that no schema is named by: compiled where the
    // unevaluated properties of the object are, and refused there by both
    for id in [Some("https://example.com/"), None] {
        let mut root = JsonMap::new();
        if let Some(id) = id {
            root.insert("$id".into(), json!(id));
        }
        root.insert(
            "$defs".into(),
            json!({ "s": { "$id": "sub/", "$ref": "nothing" } }),
        );
        root.insert("$ref".into(), json!("sub/"));
        assert!(assert_decided_alike(
            &JsonValue::Object(root.clone()),
            &instances,
            None
        ));
        root.insert("unevaluatedProperties".into(), json!(false));
        assert!(!assert_decided_alike(
            &JsonValue::Object(root),
            &instances,
            None
        ));
    }
}

/// A chain of `links` schemas, each made by `link` of the reference to the next, the last
/// `{"type": "integer"}`, and a schema referring to the first.
fn chain(links: usize, link: impl Fn(JsonValue) -> JsonValue) -> JsonValue {
    let mut definitions = JsonMap::new();
    for index in 0..links {
        let next = json!({ "$ref": format!("#/$defs/d{}", index + 1) });
        definitions.insert(format!("d{index}"), link(next));
    }
    definitions.insert(format!("d{links}"), json!({ "type": "integer" }));
    json!({ "$ref": "#/$defs/d0", "$defs": definitions })
}

/// `value` nested `levels` deep: in lists of one item, or in objects of one property `a`.
/// Built without the `json!` macro, which copies the value it is given, as deep as it nests.
fn nested(levels: usize, value: JsonValue, in_lists: bool) -> JsonValue {
    (0..levels).fold(value, |below, _| {
        if in_lists {
            JsonValue::Array(vec![below])
        } else {
            JsonValue::Object(JsonMap::from_iter([("a".to_string(), below)]))
        }
    })
}

/// What a check goes deep in: its name, the schema, and values with whether it admits each.
type DeepCheck = (&'static str, JsonValue, Vec<(JsonValue, bool)>);

/// Schemas a check goes `checks` deep in, to within a few, without leading back to itself,
/// each with values and whether it admits them: through references alone, through references
/// within `allOf`, `anyOf`, `not`, `if` and `dependentSchemas`, and through `properties`,
/// `additionalProperties` and `items` leading back to their schema for each member of a
/// value nested as deep.
fn deep_checks(checks: usize) -> Vec<DeepCheck> {
    // Two checks wait for each link holding its reference in a schema of its own
    let two = checks / 2 - 8;
    let one = checks - 8;
    let objects = |within| nested(two, within, false);
    let lists = |within| nested(two, within, true);
    let integer = || vec![(json!(1), true), (json!("a"), false)];
    vec![
        ("references", chain(one, |next| next), integer()),
        (
            "allOf",
            chain(two, |next| json!({ "allOf": [next] })),
            integer(),
        ),
        (
            "anyOf",
            chain(two, |next| json!({ "anyOf": [next] })),
            integer(),
        ),
        // Each link checks a schema of its own before the next link: where that schema is
        // handed over, the link is back at the same depth of calls for the next
        (
            "allOf after a schema of its own",
            chain(
                two,
                |next| json!({ "allOf": [{ "not": { "type": "string" } }, next] }),
            ),
            vec![(json!(1), true), (json!(1.5), false)],
        ),
        // An even number of them
        ("not", chain(two, |next| json!({ "not": next })), integer()),
        (
            "if",
            chain(two, |next| json!({ "if": true, "then": next })),
            integer(),
        ),
        (
            "dependentSchemas",
            chain(two, |next| json!({ "dependentSchemas": { "a": next } })),
            vec![(json!({ "a": 1 }), false)],
        ),
        (
            "properties",
            json!({ "type": "object", "properties": { "a": { "$ref": "#" } } }),
            vec![(objects(json!({})), true), (objects(json!(1)), false)],
        ),
        (
            "additionalProperties",
            json!({ "type": "object", "additionalProperties": { "$ref": "#" } }),
            vec![(objects(json!({})), true), (objects(json!(1)), false)],
        ),
        (
            "items",
            json!({ "type": "array", "items": { "$ref": "#" } }),
            vec![(lists(json!([])), true), (lists(json!(1)), false)],
        ),
    ]
}

/// Checks each of `deep_checks(checks)` on a thread with a stack of 256 KiB, which a value
/// nested this deep could not be checked on by calls: each is completed, going as deep as
/// asked, and decides what the schema says; with `against_the_crate`, what the crate decides
/// on a stack large enough for it. Building, compiling and dropping a value recurse as deep
/// as it nests, as does the crate's check: all of that runs on a thread with the stack for
/// it.
fn complete_deep_checks(checks: usize, against_the_crate: bool) {
    with_stack(1024, move || {
        for (shape, schema, instances) in deep_checks(checks) {
            let theirs = against_the_crate
                .then(|| crate_compiled(&schema, None).expect("expected the crate to compile it"));
            let ours = LegacySchema::compile(schema, None).expect("expected it to compile");
            for (instance, admitted) in &instances {
                let (decided, measures) = std::thread::scope(|scope| {
                    std::thread::Builder::new()
                        .stack_size(256 * 1024)
                        .spawn_scoped(scope, || ours.measured(instance))
                        .expect("expected a thread")
                        .join()
                        .expect("expected the check to end")
                });
                assert_eq!(decided, *admitted, "{shape}");
                if let Some(theirs) = &theirs {
                    assert_eq!(theirs.validate(instance).is_ok(), *admitted, "{shape}");
                }
                assert_eq!(measures.cut_short, None, "{shape}");
                // What they take while they wait, at most
                assert!(
                    measures.largest * measures.deepest < 96 * 1024 * 1024,
                    "{shape}: {measures:?}"
                );
                assert!(
                    measures.deepest > checks - 32 && measures.deepest <= checks,
                    "{shape}: {} checks waited on one another, of {checks}",
                    measures.deepest
                );
            }
        }
    });
}

/// A check that goes deep without leading back to itself is completed as the crate completes
/// it: 16,384 checks waiting on one another by default, as many as `LEGACY_SCHEMA_DEPTH` says
/// for a longer run, on a thread with the stack the crate needs for them.
#[test]
fn should_complete_a_deep_check_as_the_crate_did() {
    let checks = std::env::var("LEGACY_SCHEMA_DEPTH")
        .ok()
        .and_then(|checks| checks.parse().ok())
        .unwrap_or(1 << 14);
    complete_deep_checks(checks, true);
}

/// A chain of `links` definitions, each holding a reference to the next through a keyword of
/// another kind, the last `{"type": "integer"}`: a reference alone; an `allOf` of one schema
/// and an `if` with a `then`, for which a check waits where the value is reported on and
/// none where it is decided; two `not`s, under which the value is decided; an `anyOf`; and an
/// `allOf` of two.
fn mixed_chain(links: usize) -> JsonValue {
    let mut definitions = JsonMap::new();
    for index in 0..links {
        let next = json!({ "$ref": format!("#/$defs/d{}", index + 1) });
        let link = match index % 6 {
            0 => next,
            1 => json!({ "allOf": [next] }),
            2 => json!({ "if": true, "then": next }),
            3 => json!({ "not": { "not": next } }),
            4 => json!({ "anyOf": [next] }),
            _ => json!({ "allOf": [next, {}] }),
        };
        definitions.insert(format!("d{index}"), link);
    }
    definitions.insert(format!("d{links}"), json!({ "type": "integer" }));
    json!({ "$ref": "#/$defs/d0", "$defs": definitions })
}

/// A check right under [`MAX_DEPTH`] checks waiting on one another is completed, on a stack
/// of 256 KiB, and one past it is refused: a chain through keywords of several kinds, which
/// the crate decides alike at a depth it has the stack for.
#[test]
fn should_complete_a_mixed_check_right_under_the_bound_and_refuse_one_past_it() {
    with_stack(1024, || {
        assert!(assert_decided_alike(
            &mixed_chain(1_500),
            &[json!(1), json!("a")],
            None
        ));
        let compiled = |rounds: usize| {
            LegacySchema::compile(mixed_chain(6 * rounds), None).expect("expected it to compile")
        };
        // Six links are one round of the kinds: how many checks wait for a round
        let waiting = |rounds| compiled(rounds).measured(&json!(1)).1.deepest;
        let (shallow, deep) = (waiting(100), waiting(200));
        let a_round = (deep - shallow) / 100;
        let before = shallow - 100 * a_round;
        assert_eq!(before + 200 * a_round, deep);
        let under = (MAX_DEPTH - before - 16) / a_round;
        let past = (MAX_DEPTH - before) / a_round + 2;
        for (rounds, completed) in [(under, true), (past, false)] {
            let schema = compiled(rounds);
            for (instance, follows) in [(json!(1), true), (json!("a"), false)] {
                let (valid, measures) = std::thread::scope(|scope| {
                    std::thread::Builder::new()
                        .stack_size(256 * 1024)
                        .spawn_scoped(scope, || schema.measured(&instance))
                        .expect("expected a thread")
                        .join()
                        .expect("expected the check to end")
                });
                assert_eq!(valid, completed && follows, "{rounds} rounds");
                assert_eq!(
                    measures.cut_short,
                    (!completed).then_some(CutShort::TooDeep),
                    "{rounds} rounds"
                );
                assert!(measures.deepest <= MAX_DEPTH);
                assert!(
                    measures.deepest + 2 * a_round + 32 > MAX_DEPTH,
                    "{rounds} rounds: {} checks waited on one another",
                    measures.deepest
                );
                assert_eq!(schema.validate(&instance).is_ok(), completed && follows);
            }
        }
    });
}

/// Where a value is decided, nothing waits for a schema that decides what the one schema it
/// holds decides: 100,000 of them one within another, an `allOf` of one schema, a `then` and
/// an `else`, are decided with a handful of checks waiting, on a stack of 256 KiB, as fewer
/// of them are and as the crate decides those. Where the value is reported on, a check waits
/// for each.
#[test]
fn should_keep_nothing_waiting_for_a_schema_that_decides_what_one_it_holds_decides() {
    type Level = fn(JsonValue) -> JsonValue;
    let kinds: [(&str, Level); 4] = [
        ("allOf", |next| object([("allOf", list([next]))])),
        ("then", |next| object([("if", json!(true)), ("then", next)])),
        ("else", |next| {
            object([("if", json!({ "type": "null" })), ("else", next)])
        }),
        ("then or else", |next| {
            object([
                ("if", json!({ "not": { "type": "null" } })),
                ("then", next),
                ("else", json!(false)),
            ])
        }),
    ];
    with_stack(1024, move || {
        for (kind, level) in kinds {
            let held = |levels: usize| {
                (0..levels).fold(json!({ "type": "integer" }), |next, _| level(next))
            };
            let decided = |levels: usize| object([("not", object([("not", held(levels))]))]);
            let instances = [json!(1), json!("a"), JsonValue::Null];
            assert!(
                assert_decided_alike(&decided(40), &instances, None),
                "{kind}"
            );
            assert!(assert_decided_alike(&held(40), &instances, None), "{kind}");

            let few = LegacySchema::compile(decided(40), None).expect("expected it to compile");
            let many =
                LegacySchema::compile(decided(100_000), None).expect("expected it to compile");
            for instance in &instances {
                let (valid, measures) = std::thread::scope(|scope| {
                    std::thread::Builder::new()
                        .stack_size(256 * 1024)
                        .spawn_scoped(scope, || many.measured(instance))
                        .expect("expected a thread")
                        .join()
                        .expect("expected the check to end")
                });
                assert_eq!(valid, few.measured(instance).0, "{kind}: {instance}");
                assert_eq!(measures.cut_short, None, "{kind}");
                assert!(measures.deepest <= 8, "{kind}: {measures:?}");
            }
            // Reported on, each waits
            let reported =
                LegacySchema::compile(held(1_000), None).expect("expected it to compile");
            let (_, measures) = reported.measured(&json!(1));
            assert!(measures.deepest >= 1_000, "{kind}: {measures:?}");
        }
    });
}

/// A check that reaches itself again, the same schema against the same value in the same
/// way, has no end: its value is refused, however short the way round. One that passes to a
/// member of the value each time round ends with the value.
#[test]
fn should_refuse_a_value_whose_check_reaches_itself() {
    let round = [
        json!({ "$ref": "#" }),
        json!({ "not": { "allOf": [{ "$ref": "#/not" }] } }),
        json!({ "not": { "if": true, "then": { "$ref": "#/not" } } }),
        json!({ "allOf": [{ "$ref": "#" }] }),
        json!({ "anyOf": [{ "$ref": "#/anyOf/0" }] }),
        json!({ "oneOf": [{ "$ref": "#/oneOf/0" }] }),
        json!({ "not": { "$ref": "#/not" } }),
        json!({ "if": { "$ref": "#/if" }, "then": true }),
        json!({ "if": true, "then": { "$ref": "#" } }),
        json!({ "dependentSchemas": { "a": { "$ref": "#" } } }),
        json!({ "dependencies": { "a": { "$ref": "#" } } }),
        json!({ "propertyNames": { "$ref": "#/propertyNames" } }),
        json!({ "contains": { "$ref": "#/contains" } }),
        json!({
            "$defs": { "a": { "$ref": "#/$defs/b" }, "b": { "not": { "$ref": "#/$defs/a" } } },
            "$ref": "#/$defs/a",
        }),
        // Round by a name, and round through a schema named by an `$id`
        json!({ "$id": "https://example.com/", "allOf": [{ "$ref": "https://example.com/" }] }),
        json!({ "$defs": { "a": { "$id": "#named", "$ref": "#named" } }, "$ref": "#named" }),
    ];
    for schema in round {
        let ours = LegacySchema::compile(schema.clone(), None).expect("expected it to compile");
        for instance in [json!({ "a": 1 }), json!([1])] {
            // A keyword that does not read this kind of value never goes round
            let (valid, measures) = ours.measured(&instance);
            if measures.cut_short.is_none() {
                assert!(
                    assert_decided_alike(&schema, std::slice::from_ref(&instance), None),
                    "{schema}"
                );
                continue;
            }
            assert!(!valid, "{instance} against {schema}");
            assert_eq!(measures.cut_short, Some(CutShort::WithoutEnd), "{schema}");
            assert!(measures.deepest < 8, "{schema}: {measures:?}");
            assert!(ours.validate(&instance).is_err(), "{schema}");
        }
        // Each goes round on one of the two values
        assert!(
            [json!({ "a": 1 }), json!([1])].iter().any(|instance| ours
                .measured(instance)
                .1
                .cut_short
                .is_some()),
            "{schema}"
        );
    }
    // The same schema reached twice, the second time not on the way to itself, is no round
    let twice = json!({
        "$defs": { "a": { "type": "integer" } },
        "allOf": [{ "$ref": "#/$defs/a" }, { "$ref": "#/$defs/a" }],
        "anyOf": [{ "$ref": "#/$defs/a" }],
    });
    assert!(assert_decided_alike(&twice, &[json!(1), json!("a")], None));
    // Round only through a member of the value: ends with the value
    let tree = json!({ "properties": { "child": { "$ref": "#" } }, "required": ["name"] });
    assert_decided_alike(
        &tree,
        &[
            json!({ "name": 1, "child": { "name": 2, "child": { "name": 3 } } }),
            json!({ "name": 1, "child": { "child": { "name": 3 } } }),
        ],
        None,
    );
}

/// A run keeps no more results by what they are of than [`MEMO_CAP`], and decides the same
/// past it: a list of many items, each held to many schemas holding a schema, makes more
/// checks than the cap.
#[test]
fn should_keep_no_more_results_than_the_cap_and_decide_the_same_past_it() {
    let items = 620;
    let alternatives = 440;
    // The properties are checked in the order written: the list, then the object
    let schema = json!({
        "properties": {
            "list": {
                "items": {
                    "allOf": (0..alternatives)
                        .map(|index| json!({ "not": { "const": format!("not {index}") } }))
                        .collect::<Vec<_>>(),
                },
            },
            "object": {
                "unevaluatedProperties": false,
                "allOf": [
                    { "properties": { "a": {} } },
                    { "$ref": "#/$defs/shared" },
                    { "$ref": "#/$defs/shared" },
                ],
            },
        },
        "$defs": { "shared": { "not": { "type": "string" } } },
    });
    let list: Vec<JsonValue> = (0..items).map(|index| json!(index)).collect();
    let admitted = json!({ "list": list, "object": { "a": 1 } });
    let unevaluated = json!({ "list": list, "object": { "a": 1, "b": 2 } });
    let mut with_a_refused_item = list;
    with_a_refused_item.push(json!(format!("not {}", alternatives - 1)));
    let refused = json!({ "list": with_a_refused_item, "object": { "a": 1 } });

    let theirs = crate_compiled(&schema, None).expect("expected the crate to compile it");
    let ours = LegacySchema::compile(schema, None).expect("expected it to compile");
    for (instance, follows) in [(admitted, true), (unevaluated, false), (refused, false)] {
        let (valid, measures) = ours.measured(&instance);
        assert_eq!(valid, follows);
        assert_eq!(theirs.validate(&instance).is_ok(), follows);
        assert!(
            measures.made > MEMO_CAP,
            "only {} checks made, which the cap of {MEMO_CAP} holds",
            measures.made
        );
        assert_eq!(measures.kept, MEMO_CAP);
        assert_eq!(measures.cut_short, None);
    }
}

/// The keywords beside an `unevaluatedProperties` are read once for a property however many
/// references lead to them: each of 24 levels holds two references to the level below, which
/// read over again for each would be 16 million readings of the last.
#[test]
fn should_read_what_evaluates_a_property_once_however_many_references_lead_to_it() {
    let graph = |levels: usize| {
        let mut definitions = JsonMap::new();
        definitions.insert(
            "l0".into(),
            json!({ "properties": { "a": { "type": "integer" } } }),
        );
        for level in 1..=levels {
            let below = json!({ "$ref": format!("#/$defs/l{}", level - 1) });
            definitions.insert(
                format!("l{level}"),
                json!({ "allOf": [below.clone(), below] }),
            );
        }
        json!({
            "$ref": format!("#/$defs/l{levels}"),
            "unevaluatedProperties": false,
            "$defs": definitions,
        })
    };
    let instances = [
        json!({ "a": 1 }),
        json!({ "a": "not an integer" }),
        json!({ "a": 1, "b": 2 }),
        json!({}),
    ];
    // As the crate decides it, where the crate can: it compiles every reading of every level
    assert!(assert_decided_alike(&graph(8), &instances, None));

    let ours = LegacySchema::compile(graph(24), None).expect("expected it to compile");
    for (instance, admitted) in instances.iter().zip([true, false, false, true]) {
        let (valid, measures) = ours.measured(instance);
        assert_eq!(valid, admitted, "{instance}");
        assert!(
            measures.made < 1_000,
            "{instance}: {} checks made",
            measures.made
        );
        assert_eq!(ours.validate(instance).is_ok(), admitted, "{instance}");
    }
}

/// The unevaluated properties of an object are compiled through each reference beside them,
/// one after another, and a property is read through them: a chain of references as long as
/// a state transition of 20,480 bytes holds (13 bytes a reference at the least, so under
/// 1,600), the last of which evaluates the property `a`, compiles on a stack of 512 KiB, and
/// on the same stack admits a value holding `a` alone and refuses one holding a property
/// nothing evaluates, each property read through every reference of the chain.
#[test]
fn should_compile_unevaluated_properties_through_as_many_references_as_a_transition_holds() {
    let links = 1_600;
    let mut definitions = JsonMap::new();
    for index in 0..links {
        definitions.insert(
            format!("d{index}"),
            json!({ "$ref": format!("#/$defs/d{}", index + 1) }),
        );
    }
    definitions.insert(format!("d{links}"), json!({ "properties": { "a": {} } }));
    let schema = json!({
        "$ref": "#/$defs/d0",
        "unevaluatedProperties": false,
        "$defs": definitions,
    });
    let checked = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn_scoped(scope, || {
                let compiled = LegacySchema::compile(schema.clone(), None).ok()?;
                let checked = [json!({ "a": 1 }), json!({ "a": 1, "b": 2 })]
                    .map(|instance| (compiled.measured(&instance), compiled.validate(&instance)));
                Some(checked)
            })
            .expect("expected a thread")
            .join()
            .expect("expected the compile and the checks to end")
    });
    let [(evaluated, admitted), (unevaluated, refused)] = checked.expect("expected it to compile");
    assert_eq!((evaluated.0, admitted.is_ok()), (true, true));
    assert_eq!((unevaluated.0, refused.is_ok()), (false, false));
    // The value is held to the chain once, and each property read through it once: a check
    // waits for each reference either way
    for (measures, properties) in [(evaluated.1, 1), (unevaluated.1, 2)] {
        assert_eq!(measures.cut_short, None);
        assert!(measures.deepest > links, "{measures:?}");
        assert!(measures.made > (1 + properties) * links, "{measures:?}");
    }
    let unexpected = refused.expect_err("expected the value to be refused");
    assert_eq!(unexpected.keyword, "unevaluatedProperties");
    assert_eq!(unexpected.params.get("unexpected"), Some(&json!(["b"])));
}

/// Each meta-schema the validator held is held here and parses, and a value a reference
/// leads to one is held to it as the crate held it: to the whole of it, which for most does
/// not compile as draft 2020-12 with formats checked, so that the reference admits nothing,
/// and to a schema within it that does.
#[test]
fn should_reach_each_meta_schema_held_by_its_url() {
    let mut held = 0;
    for (url, parses) in stored_meta_schemas() {
        assert!(parses, "{url}");
        for reference in [
            url.to_string(),
            format!("{url}#/properties/title"),
            format!("{url}#/properties/maxLength"),
            format!("{url}#/properties/nothing"),
        ] {
            assert!(assert_decided_alike(
                &json!({ "properties": { "a": { "$ref": reference } } }),
                &[
                    json!({ "a": {} }),
                    json!({ "a": { "type": "string", "maxLength": 3 } }),
                    json!({ "a": { "type": 5, "maxLength": "3" } }),
                    json!({ "a": "a title" }),
                    json!({ "a": 5 }),
                    json!({}),
                ],
                None
            ));
        }
        held += 1;
    }
    assert_eq!(held, 11);
    // One of them reached, and followed
    let title = LegacySchema::compile(
        json!({ "$ref": "http://json-schema.org/draft-07/schema#/properties/title" }),
        None,
    )
    .expect("expected it to compile");
    assert!(title.validate(&json!("a title")).is_ok());
    assert!(title.validate(&json!(5)).is_err());
}

/// A list of `items` whole numbers, and a schema for its items that holds each to
/// `alternatives` schemas holding a schema: more checks than [`MEMO_CAP`].
fn more_checks_than_the_cap() -> (JsonValue, Vec<JsonValue>) {
    let (items, alternatives) = (620, 440);
    let held = json!({
        "allOf": (0..alternatives)
            .map(|index| json!({ "not": { "const": format!("not {index}") } }))
            .collect::<Vec<_>>(),
    });
    (held, (0..items).map(|index| json!(index)).collect())
}

/// `levels` definitions `l1` up, each made by `level` of its number and a reference to the
/// one below, above the definition `l0`, `last`.
fn levels_of_references(
    levels: usize,
    last: JsonValue,
    level: impl Fn(usize, JsonValue) -> JsonValue,
) -> JsonMap<String, JsonValue> {
    let mut definitions = JsonMap::new();
    definitions.insert("l0".into(), last);
    for number in 1..=levels {
        let below = json!({ "$ref": format!("#/$defs/l{}", number - 1) });
        definitions.insert(format!("l{number}"), level(number, below));
    }
    definitions
}

/// Once a run holds [`MEMO_CAP`] results it keeps the rest two bits each, so that what is
/// reached after is still made once: a first property makes more checks than the cap, and a
/// later one is an object whose unevaluated properties are read through 24 levels of two
/// references each, 16 million readings of the last were each made again. A property after
/// it is held to one schema in both of the ways a value is checked, which are kept apart.
#[test]
fn should_make_each_check_once_past_the_cap_of_what_is_kept() {
    let (held, list) = more_checks_than_the_cap();
    let schema = |levels: usize| {
        let definitions = levels_of_references(
            levels,
            json!({ "properties": { "a": { "type": "integer" } } }),
            |_, below| json!({ "allOf": [below.clone(), below] }),
        );
        let mut definitions = definitions;
        definitions.insert("bytes".into(), json!({ "allOf": [{ "byteArray": true }] }));
        json!({
            "properties": {
                "list": { "items": held },
                "object": { "$ref": format!("#/$defs/l{levels}"), "unevaluatedProperties": false },
                // Decided first, where any value is a byte array, then reported on
                "bytes": {
                    "anyOf": [{ "$ref": "#/$defs/bytes" }],
                    "allOf": [{ "$ref": "#/$defs/bytes" }],
                },
            },
            "$defs": definitions,
        })
    };
    let instances = [
        (
            json!({ "list": list, "object": { "a": 1 }, "bytes": [1, 2] }),
            true,
        ),
        (json!({ "list": list, "object": { "a": 1, "b": 2 } }), false),
        (
            json!({ "list": list, "object": { "a": "not an integer" } }),
            false,
        ),
        (json!({ "list": list, "bytes": "not bytes" }), false),
    ];
    // As the crate decides it, on a graph it reads in a time a test has
    let values: Vec<JsonValue> = instances.iter().map(|(value, _)| value.clone()).collect();
    assert!(assert_decided_alike(&schema(8), &values, None));

    let ours = LegacySchema::compile(schema(24), None).expect("expected it to compile");
    for (instance, admitted) in &instances {
        let (valid, measures) = ours.measured(instance);
        assert_eq!(valid, *admitted, "{measures:?}");
        // The checks of the list, one of each item against each schema, and under a thousand
        // more
        assert!(
            measures.made < list.len() * 441 + 1_000,
            "{} checks made",
            measures.made
        );
        assert_eq!(measures.kept, MEMO_CAP);
        assert!(measures.kept_past_the_cap > 0);
        assert_eq!(ours.validate(instance).is_ok(), *admitted);
    }
}

/// The same where each level of the references makes checks of its own between its two
/// references to the level below: the first makes more than [`MEMO_CAP`], which every level
/// shares, and each makes 1,240 more that are its own.
#[test]
fn should_make_each_check_once_where_every_level_of_references_makes_its_own() {
    let (held, list) = more_checks_than_the_cap();
    let schema = |levels: usize| {
        let mut definitions = levels_of_references(
            levels,
            json!({ "properties": { "a": { "type": "integer" }, "list": {} } }),
            |number, below| {
                let own = json!({
                    "properties": {
                        "list": {
                            "items": {
                                "allOf": [
                                    { "$ref": "#/$defs/held" },
                                    { "not": { "const": format!("level {number}") } },
                                ],
                            },
                        },
                    },
                });
                json!({ "allOf": [below.clone(), own, below] })
            },
        );
        definitions.insert("held".into(), held.clone());
        json!({
            "$ref": format!("#/$defs/l{levels}"),
            "unevaluatedProperties": false,
            "$defs": definitions,
        })
    };
    let mut refused_by_a_level = list.clone();
    refused_by_a_level.push(json!("level 3"));
    let instances = [
        (json!({ "a": 1, "list": list }), true),
        (json!({ "a": 1, "list": list, "b": 2 }), false),
        (json!({ "a": 1, "list": refused_by_a_level }), false),
    ];
    let values: Vec<JsonValue> = instances.iter().map(|(value, _)| value.clone()).collect();
    assert!(assert_decided_alike(&schema(4), &values, None));

    let ours = LegacySchema::compile(schema(24), None).expect("expected it to compile");
    for (instance, admitted) in &instances {
        let (valid, measures) = ours.measured(instance);
        assert_eq!(valid, *admitted, "{measures:?}");
        // The checks all levels share, and those of each level: three for an item
        assert!(
            measures.made < list.len() * 441 + 24 * 3 * (list.len() + 1) + 2_000,
            "{} checks made",
            measures.made
        );
        assert_eq!(measures.kept, MEMO_CAP);
        assert!(measures.kept_past_the_cap > 24 * list.len());
        assert_eq!(ours.validate(instance).is_ok(), *admitted);
    }
}

// ---- the stack the crate takes for each check this code counts ----

fn object(entries: impl IntoIterator<Item = (&'static str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        entries
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    )
}

fn list(items: impl IntoIterator<Item = JsonValue>) -> JsonValue {
    JsonValue::Array(items.into_iter().collect())
}

thread_local! {
    /// The lowest address [`StackProbe`] was reached at on this thread.
    static DEEPEST_REACHED: Cell<usize> = const { Cell::new(usize::MAX) };
}

/// A keyword of the crate that admits every value and notes how far down the stack the
/// crate is when it reaches it.
struct StackProbe;

impl StackProbe {
    #[inline(never)]
    fn reached() {
        let here = 0_u8;
        let address = std::hint::black_box(&here) as *const u8 as usize;
        DEEPEST_REACHED.set(DEEPEST_REACHED.get().min(address));
    }
}

impl jsonschema::Keyword for StackProbe {
    fn validate<'instance>(
        &self,
        _: &'instance JsonValue,
        _: &jsonschema::paths::JsonPointerNode,
    ) -> jsonschema::ErrorIterator<'instance> {
        Self::reached();
        Box::new(None.into_iter())
    }

    fn is_valid(&self, _: &JsonValue) -> bool {
        Self::reached();
        true
    }
}

/// The chains [`CRATE_STACK`] is measured on, by name: a schema `levels` deep through one
/// keyword, in one of the two ways the crate checks a value, ending in a [`StackProbe`], and
/// a value that leads the check of it there. Every level is one schema object holding the
/// next, so a level is one check waiting in this code's count, or two where
/// [`CRATE_STACK`] says so. A name ending in `, decided` holds the chain under two `not`s,
/// where the crate decides a value (`is_valid`); the others hold it at the root, where the
/// crate reports on one (`validate`). A name beginning with `unevaluated through` is an
/// object whose unevaluated properties follow the probe, and whose keywords are read for a
/// property through `levels` objects, the last of which leaves it unevaluated: each a
/// reading waiting in this code's count.
fn unit_chain(name: &str, levels: usize) -> Option<(JsonValue, JsonValue)> {
    let (shape, decided) = match name.strip_suffix(", decided") {
        Some(shape) => (shape, true),
        None => (name, false),
    };
    let probe = || object([("stackProbe", json!(true))]);
    let flat = || object([("a", json!(1))]);
    let objects = || nested(levels + 2, json!({}), false);
    let lists = || nested(levels + 2, json!([]), true);
    type Level = fn(JsonValue) -> JsonValue;
    let references = |last: JsonValue| {
        let mut definitions = JsonMap::new();
        for index in 0..levels {
            definitions.insert(
                format!("d{index}"),
                json!({ "$ref": format!("#/$defs/d{}", index + 1) }),
            );
        }
        definitions.insert(format!("d{levels}"), last);
        JsonValue::Object(definitions)
    };
    let (schema, instance) = if let Some(through) = shape.strip_prefix("unevaluated through ") {
        let chain = |level: Level| (0..levels).fold(json!({}), |next, _| level(next));
        let schema = match through {
            "allOf" => object([
                ("unevaluatedProperties", probe()),
                (
                    "allOf",
                    list([chain(|next| object([("allOf", list([next]))]))]),
                ),
            ]),
            "anyOf" => object([
                ("unevaluatedProperties", probe()),
                (
                    "anyOf",
                    list([chain(|next| object([("anyOf", list([next]))]))]),
                ),
            ]),
            "oneOf" => object([
                ("unevaluatedProperties", probe()),
                (
                    "oneOf",
                    list([chain(|next| object([("oneOf", list([next]))]))]),
                ),
            ]),
            "if" => object([
                ("unevaluatedProperties", probe()),
                (
                    "if",
                    chain(|next| object([("if", next), ("then", json!(true))])),
                ),
                ("then", json!(true)),
            ]),
            "then" => object([
                ("unevaluatedProperties", probe()),
                ("if", json!(true)),
                (
                    "then",
                    chain(|next| object([("if", json!(true)), ("then", next)])),
                ),
            ]),
            "dependentSchemas" => object([
                ("unevaluatedProperties", probe()),
                (
                    "dependentSchemas",
                    object([(
                        "a",
                        chain(|next| object([("dependentSchemas", object([("a", next)]))])),
                    )]),
                ),
            ]),
            "$ref" => object([
                ("unevaluatedProperties", probe()),
                ("$ref", json!("#/$defs/d0")),
                ("$defs", references(json!({}))),
            ]),
            _ => return None,
        };
        (schema, flat())
    } else if shape == "$ref" {
        (
            object([
                ("$ref", json!("#/$defs/d0")),
                ("$defs", references(probe())),
            ]),
            flat(),
        )
    } else {
        let (level, instance): (Level, JsonValue) = match shape {
            "allOf" => (|next| object([("allOf", list([next]))]), flat()),
            "allOf of two" => (|next| object([("allOf", list([next, json!({})]))]), flat()),
            "anyOf" => (|next| object([("anyOf", list([next]))]), flat()),
            "anyOf of two" => (
                |next| object([("anyOf", list([json!(false), next]))]),
                flat(),
            ),
            "oneOf" => (|next| object([("oneOf", list([next]))]), flat()),
            "oneOf of two" => (
                |next| object([("oneOf", list([json!(false), next]))]),
                flat(),
            ),
            "not" => (|next| object([("not", next)]), flat()),
            "if" => (|next| object([("if", next), ("then", json!(true))]), flat()),
            "then" => (|next| object([("if", json!(true)), ("then", next)]), flat()),
            "else" => (
                |next| object([("if", json!(false)), ("else", next)]),
                flat(),
            ),
            "dependentSchemas" => (
                |next| object([("dependentSchemas", object([("a", next)]))]),
                flat(),
            ),
            "dependencies" => (
                |next| object([("dependencies", object([("a", next)]))]),
                flat(),
            ),
            "properties" => (
                |next| object([("properties", object([("a", next)]))]),
                objects(),
            ),
            "patternProperties" => (
                |next| object([("patternProperties", object([("a", next)]))]),
                objects(),
            ),
            "additionalProperties" => (|next| object([("additionalProperties", next)]), objects()),
            "properties beside additionalProperties" => (
                |next| {
                    object([
                        ("properties", object([("a", next)])),
                        ("additionalProperties", json!(false)),
                    ])
                },
                objects(),
            ),
            "items" => (|next| object([("items", next)]), lists()),
            "prefixItems" => (|next| object([("prefixItems", list([next]))]), lists()),
            "additionalItems" => (
                |next| object([("items", json!([])), ("additionalItems", next)]),
                lists(),
            ),
            "contains" => (|next| object([("contains", next)]), lists()),
            "unevaluatedProperties" => {
                (|next| object([("unevaluatedProperties", next)]), objects())
            }
            _ => return None,
        };
        ((0..levels).fold(probe(), |next, _| level(next)), instance)
    };
    let schema = if decided {
        let JsonValue::Object(mut root) = schema else {
            return None;
        };
        // The definitions stay at the root, where the references name them
        let definitions = root.remove("$defs");
        let mut decided = JsonMap::new();
        decided.insert("not".into(), object([("not", JsonValue::Object(root))]));
        if let Some(definitions) = definitions {
            decided.insert("$defs".into(), definitions);
        }
        JsonValue::Object(decided)
    } else {
        schema
    };
    Some((schema, instance))
}

/// The stack the crate takes to reach the probe of the chain `name` of `levels`, in bytes,
/// and how many checks wait on one another in this code on the same chain.
fn stack_and_waiting(name: &str, levels: usize) -> (usize, usize) {
    let (schema, instance) =
        unit_chain(name, levels).unwrap_or_else(|| panic!("no chain named {name}"));
    let theirs = JSONSchema::options()
        .with_draft(Draft::Draft202012)
        .with_keyword("stackProbe", |_, _, _| Ok(Box::new(StackProbe)))
        .compile(&schema)
        .unwrap_or_else(|error| panic!("{name}: the crate refuses the chain: {error}"));
    let ours = LegacySchema::compile(schema.clone(), None).expect("expected it to compile");
    let taken = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(64 * 1024 * 1024)
            .spawn_scoped(scope, || {
                let from = 0_u8;
                let from = std::hint::black_box(&from) as *const u8 as usize;
                DEEPEST_REACHED.set(usize::MAX);
                let _ = theirs.validate(&instance).is_ok();
                let reached = DEEPEST_REACHED.get();
                assert_ne!(reached, usize::MAX, "{name}: the probe was not reached");
                from - reached
            })
            .expect("expected a thread")
            .join()
            .expect("expected the check to end")
    });
    (taken, ours.measured(&instance).1.deepest)
}

/// The chains of [`unit_chain`], each with how many checks wait on one another in this code
/// for a level of it, and the bytes of stack the crate took for one such check, measured as
/// [`stack_and_waiting`] measures it in a build of the `release` profile (rustc 1.98.1,
/// aarch64-apple-darwin). The bytes are a record, to be measured again with
///
/// ```text
/// cargo test --release -p dpp --features all_features --lib stack_the_crate_takes -- --nocapture
/// ```
///
/// and differ in another profile or for another target; the test holds this code to the
/// count of checks alone.
const CRATE_STACK: [(&str, usize, usize); 46] = [
    ("allOf", 1, 208),
    ("allOf, decided", 0, 0),
    ("allOf of two", 1, 1600),
    ("allOf of two, decided", 1, 64),
    ("anyOf", 1, 64),
    ("anyOf of two", 1, 64),
    ("oneOf", 1, 96),
    ("oneOf of two", 1, 96),
    ("not", 1, 48),
    ("if", 1, 48),
    ("then", 1, 272),
    ("then, decided", 0, 0),
    ("else", 1, 272),
    ("else, decided", 0, 0),
    ("$ref", 1, 1712),
    ("$ref, decided", 1, 1104),
    ("dependentSchemas", 1, 1616),
    ("dependentSchemas, decided", 1, 96),
    ("dependencies", 1, 1616),
    ("dependencies, decided", 1, 96),
    ("properties", 1, 2128),
    ("properties, decided", 1, 80),
    ("patternProperties", 1, 1648),
    ("patternProperties, decided", 1, 224),
    ("additionalProperties", 1, 1632),
    ("additionalProperties, decided", 1, 80),
    ("properties beside additionalProperties", 1, 624),
    ("properties beside additionalProperties, decided", 1, 96),
    ("items", 1, 1648),
    ("items, decided", 1, 80),
    ("prefixItems", 1, 1712),
    ("prefixItems, decided", 1, 96),
    ("additionalItems", 1, 3008),
    ("additionalItems, decided", 1, 80),
    ("contains", 1, 80),
    ("unevaluatedProperties", 2, 728),
    ("unevaluatedProperties, decided", 2, 176),
    ("unevaluated through allOf", 1, 1184),
    ("unevaluated through allOf, decided", 1, 512),
    ("unevaluated through anyOf", 1, 864),
    ("unevaluated through oneOf", 1, 864),
    ("unevaluated through if", 1, 864),
    ("unevaluated through then", 1, 864),
    ("unevaluated through dependentSchemas", 1, 864),
    ("unevaluated through $ref", 1, 864),
    ("unevaluated through $ref, decided", 1, 288),
];

/// Each check this code counts as waiting, by the keyword that leads to it and the way the
/// value is checked, is one schema of the chain measured for it: a level of the chain adds
/// the number of waiting checks [`CRATE_STACK`] records. The stack the crate takes for a
/// level is printed beside what was recorded.
#[test]
fn should_count_the_checks_waiting_as_the_stack_the_crate_takes_is_recorded_for() {
    with_stack(256, || {
        for (name, checks_a_level, recorded) in CRATE_STACK {
            let (shallow, deep) = (40, 140);
            let (stack_shallow, waiting_shallow) = stack_and_waiting(name, shallow);
            let (stack_deep, waiting_deep) = stack_and_waiting(name, deep);
            let levels = deep - shallow;
            assert_eq!(
                waiting_deep - waiting_shallow,
                checks_a_level * levels,
                "{name}: checks waiting"
            );
            // A level no check waits for: the stack the crate takes for the level
            eprintln!(
                "{name}: {} bytes of stack a check, {recorded} recorded",
                stack_deep.saturating_sub(stack_shallow) / (checks_a_level.max(1) * levels)
            );
        }
    });
}

/// A schema that names a base URI is not left for the schema it holds, where a value is
/// decided as where it is reported on: a reference in the schema held is read under the base
/// URI named.
#[test]
fn should_read_a_reference_under_the_base_uri_of_the_schema_holding_it_where_a_value_is_decided() {
    let schema = json!({
        "$id": "https://example.com/",
        "not": { "not": { "$id": "sub/", "allOf": [{ "$ref": "leaf" }] } },
        "$defs": {
            "at_the_root": { "$id": "leaf", "const": "at the root" },
            "one_deep": { "$id": "sub/leaf", "const": "one deep" },
        },
    });
    assert!(assert_decided_alike(
        &schema,
        &[json!("at the root"), json!("one deep")],
        None
    ));
    let ours = LegacySchema::compile(schema, None).expect("expected it to compile");
    assert!(ours.validate(&json!("one deep")).is_ok());
    assert!(ours.validate(&json!("at the root")).is_err());
}
