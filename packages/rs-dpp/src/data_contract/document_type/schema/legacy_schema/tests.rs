//! Holds [`LegacySchema`] to the `jsonschema` crate it decides as: every schema here is
//! compiled by both and every value checked by both, and the two must agree on whether the
//! schema compiles and on whether the value follows it.

use super::root_keys::read_root_keywords;
use super::{LegacySchema, REGISTRATION_PATTERN_SIZE_LIMIT};
use crate::validation::crate_reference::byte_array_keyword::ByteArrayKeyword;
use jsonschema::{Draft, JSONSchema, RegexEngine, RegexOptions};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde_json::{json, Map as JsonMap, Value as JsonValue};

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
        let expected = theirs.validate(instance).is_ok();
        admitted += usize::from(expected);
        let decided = ours.validate(instance);
        assert_eq!(
            expected,
            decided.is_ok(),
            "{instance} against {schema}: the crate {}, this {decided:?}",
            if expected { "admits it" } else { "refuses it" }
        );
    }
    Some(admitted)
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
    let target = match rng.gen_range(0..12) {
        0 if place.passed_to_a_member && !place.in_definitions && !place.with_unevaluated => "#",
        1..=3 if !leads_back => "#/$defs/x",
        4..=5 if !leads_back => "#/$defs/y",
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
    // An absolute `$id` makes `#` name this object
    let place = if rng.gen_ratio(1, 25) {
        match rng.gen_range(0..4) {
            0 => {
                map.insert("$id".into(), json!("http://example.com/root/"));
                Place {
                    passed_to_a_member: false,
                    ..place
                }
            }
            1 => {
                map.insert("$id".into(), json!("sub/"));
                place
            }
            2 => {
                map.insert("$id".into(), json!("relative"));
                place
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
        depth: 3,
        passed_to_a_member: false,
        in_definitions: false,
        with_unevaluated: rng.gen_bool(0.5),
    };
    let mut root = schema(rng, place);
    if let JsonValue::Object(map) = &mut root {
        let in_definitions = Place {
            in_definitions: true,
            ..place
        };
        map.insert(
            "$defs".into(),
            json!({ "x": schema(rng, in_definitions), "y": schema(rng, in_definitions) }),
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

/// Runs `test` on a thread with `megabytes` of stack: a check that goes as deep as a check may
/// go uses more of it unoptimized than a test thread has.
fn with_stack(megabytes: usize, test: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(megabytes * 1024 * 1024)
        .spawn(test)
        .expect("expected a thread")
        .join()
        .expect("expected the test to pass");
}

#[test]
fn should_refuse_a_value_a_reference_leads_around_without_end() {
    let megabytes = std::env::var("LEGACY_SCHEMA_STACK_MB")
        .ok()
        .and_then(|size| size.parse().ok())
        .unwrap_or(64);
    with_stack(megabytes, || {
        // A reference leading back to its own schema on the same value: the value is refused
        for schema in [
            json!({ "$ref": "#" }),
            json!({ "allOf": [{ "$ref": "#/allOf/0" }] }),
            json!({ "$defs": { "a": { "$ref": "#/$defs/b" }, "b": { "$ref": "#/$defs/a" } }, "$ref": "#/$defs/a" }),
        ] {
            let ours = LegacySchema::compile(schema.clone(), None).expect("expected it to compile");
            assert!(ours.validate(&json!({ "a": 1 })).is_err(), "{schema}");
            assert!(ours.validate(&json!(1)).is_err(), "{schema}");
        }
    });
    // Where the unevaluated properties of an object are compiled through its references, one
    // leading back to itself is refused with the schema
    assert!(LegacySchema::compile(
        json!({ "unevaluatedProperties": false, "allOf": [{ "$ref": "#/allOf/0" }] }),
        None
    )
    .is_err());
    // A reference that passes to a member of the value each time ends with the value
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
}

/// Where the schemas of two `dependentSchemas` both say what evaluates a property, the first
/// written decides.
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
