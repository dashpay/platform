//! Tests of what every generation of the builder shares: the keyword and type tables, the
//! version dispatch, and the generated schemas and existing validator the generations'
//! tests compare with.

use super::*;
use crate::tests::fixtures::get_dashpay_contract_fixture;
#[cfg(feature = "validation")]
use crate::validation::crate_reference::JsonSchemaValidator;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use strum::IntoEnumIterator;

fn object(node: &SchemaNode) -> &ObjectConstraints {
    node.object.as_deref().expect("expected object keywords")
}

/// Whether the existing validator, compiling `schema` as the document validator compiles a
/// document schema, accepts `document`.
#[cfg(feature = "validation")]
pub(super) fn existing_validator_accepts(
    schema: &serde_json::Value,
    document: &serde_json::Value,
) -> bool {
    JsonSchemaValidator::new()
        .compile_and_validate(schema, document, PlatformVersion::latest())
        .expect("expected the schema to compile")
        .is_valid()
}

#[test]
fn should_build_only_at_a_protocol_version_selecting_the_builder() {
    for protocol_version in [13, 14] {
        let platform_version =
            PlatformVersion::get(protocol_version).expect("expected the version");
        let contract = get_dashpay_contract_fixture(None, 0, platform_version.protocol_version)
            .data_contract_owned();
        let name = contract
            .document_types()
            .keys()
            .next()
            .expect("expected a document type")
            .clone();
        let error = contract
            .document_type_validation_schema(&name, platform_version)
            .expect_err("expected the protocol version to be refused");
        assert!(
            error
                .to_string()
                .contains("checks no document against a validation schema"),
            "{error}"
        );
    }

    let platform_version = PlatformVersion::latest();
    let contract = get_dashpay_contract_fixture(None, 0, platform_version.protocol_version)
        .data_contract_owned();
    let name = contract
        .document_types()
        .keys()
        .next()
        .expect("expected a document type")
        .clone();
    contract
        .document_type_validation_schema(&name, platform_version)
        .expect("expected the latest protocol version to be accepted");
}

#[test]
fn should_name_every_json_type_and_read_it_back() {
    for json_type in JsonType::iter() {
        assert_eq!(JsonType::from_name(json_type.name()), Some(json_type));
    }
    assert_eq!(JsonType::Integer.name(), "integer");
    assert_eq!(JsonType::from_name("Integer"), None);
}

#[test]
fn should_name_every_keyword_once_and_read_it_back() {
    let mut names = BTreeSet::new();
    for keyword in SchemaKeyword::iter() {
        assert!(names.insert(keyword.name()), "{keyword:?} shares its name");
        assert_eq!(SchemaKeyword::from_name(keyword.name()), Some(keyword));
    }
    for (keyword, name) in [
        (SchemaKeyword::Any(AnyKeyword::Ref), "$ref"),
        (SchemaKeyword::Resolution(ResolutionKeyword::Id), "$id"),
        (
            SchemaKeyword::Object(ObjectKeyword::AdditionalProperties),
            "additionalProperties",
        ),
        (
            SchemaKeyword::Number(NumberKeyword::MultipleOf),
            "multipleOf",
        ),
        (
            SchemaKeyword::Storage(StorageKeyword::ContentMediaType),
            "contentMediaType",
        ),
        (
            SchemaKeyword::Storage(StorageKeyword::RequiredSince),
            "requiredSince",
        ),
        (
            SchemaKeyword::Relationship(RelationshipKeyword::DistinctFrom),
            "distinctFrom",
        ),
        (SchemaKeyword::Array(ArrayKeyword::ByteArray), "byteArray"),
    ] {
        assert_eq!(keyword.name(), name);
    }
}

#[test]
fn should_say_what_checks_each_keyword() {
    // The validator's keyword table is tied to the pinned validator by the probes below;
    // `byteArray` is the keyword Platform registers with it
    for keyword in SchemaKeyword::iter() {
        let name = keyword.name();
        let expected = if VALIDATOR_KEYWORDS.contains(&name) || name == "byteArray" {
            CheckedBy::JsonSchemaValidator
        } else if matches!(name, "maxBytes" | "encryptedFor") {
            CheckedBy::DocumentTypeParser
        } else if matches!(keyword, SchemaKeyword::Relationship(_)) {
            CheckedBy::Relationship
        } else {
            CheckedBy::Nothing
        };
        assert_eq!(keyword.checked_by(), expected, "{name}");
        assert_eq!(
            keyword.constrains_a_value(),
            matches!(
                expected,
                CheckedBy::JsonSchemaValidator | CheckedBy::DocumentTypeParser
            ),
            "{name}"
        );
    }
}

#[test]
fn should_classify_every_keyword_a_document_meta_schema_admits() {
    let mut admitted = BTreeSet::new();
    let mut admitted_at_the_root = BTreeSet::new();
    let mut versions = 0;
    let meta_schemas = Path::new(env!("CARGO_MANIFEST_DIR")).join("schema/meta_schemas/document");
    for entry in fs::read_dir(&meta_schemas).expect("expected the document meta-schemas") {
        let path = entry
            .expect("expected a meta-schema directory")
            .path()
            .join("document-meta.json");
        if !path.is_file() {
            continue;
        }
        let meta_schema: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(&path).expect("expected the meta-schema to read"),
        )
        .expect("expected the meta-schema to be JSON");
        let document_schema = meta_schema["$defs"]["documentSchema"]["properties"]
            .as_object()
            .unwrap_or_else(|| panic!("expected `documentSchema` in {}", path.display()));
        admitted.extend(document_schema.keys().cloned());
        // From v3
        if let Some(properties) =
            meta_schema["$defs"]["documentArrayItem"]["properties"].as_object()
        {
            admitted.extend(properties.keys().cloned());
        }
        if let Some(properties) = meta_schema["properties"].as_object() {
            admitted_at_the_root.extend(properties.keys().cloned());
        }
        versions += 1;
    }
    assert!(
        versions >= 4,
        "expected the document meta-schemas from v0, found {versions}"
    );

    let unclassified: Vec<_> = admitted
        .iter()
        .filter(|keyword| SchemaKeyword::from_name(keyword).is_none())
        .collect();
    assert!(
        unclassified.is_empty(),
        "keywords a document meta-schema admits below the root that `SchemaKeyword` does not classify, which the builder would skip unread: {unclassified:?}"
    );

    // At the root, a key the validator compiles must be a keyword the validation schema holds
    let unheld_at_the_root: Vec<_> = admitted_at_the_root
        .iter()
        .filter(|key| {
            VALIDATOR_KEYWORDS.contains(&key.as_str()) && SchemaKeyword::from_name(key).is_none()
        })
        .collect();
    assert!(
        unheld_at_the_root.is_empty(),
        "keys a document meta-schema admits at the root that the validator compiles but the validation schema does not hold: {unheld_at_the_root:?}"
    );
}

#[test]
fn should_build_the_validation_schema_of_a_contract_document_type() {
    let platform_version = PlatformVersion::latest();
    let contract = get_dashpay_contract_fixture(None, 0, platform_version.protocol_version)
        .data_contract_owned();

    for (name, document_type) in contract.document_types() {
        let schema = contract
            .document_type_validation_schema(name, platform_version)
            .unwrap_or_else(|error| panic!("expected `{name}` to build: {error}"));
        let property_names: BTreeSet<&str> = object(&schema.root)
            .properties
            .iter()
            .flatten()
            .map(|(name, _)| name.as_str())
            .collect();
        let document_type_property_names: BTreeSet<&str> = document_type
            .properties()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(property_names, document_type_property_names, "{name}");
    }
}

/// A small deterministic generator, so that the generated cases are the same on every run.
#[cfg(feature = "validation")]
pub(super) struct Cases(pub(super) u64);

#[cfg(feature = "validation")]
impl Cases {
    /// xorshift64*.
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    pub(super) fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }

    fn pick(&mut self, values: &[serde_json::Value]) -> serde_json::Value {
        values[self.below(values.len())].clone()
    }
}

/// The values the generated schemas compare with and the generated documents carry.
#[cfg(feature = "validation")]
pub(super) fn generated_values() -> Vec<serde_json::Value> {
    use serde_json::json;
    vec![
        json!(null),
        json!(true),
        json!(false),
        json!(0),
        json!(1),
        json!(-1),
        json!(2),
        json!(1.5),
        json!(2.0),
        json!(10),
        json!(255),
        json!(256),
        json!(-0.5),
        json!(""),
        json!("a"),
        json!("abc"),
        json!("b1"),
        json!("2026-10-20"),
        json!("a@b.co"),
        json!("10.0.0.1"),
        json!("http://x"),
        json!([]),
        json!([1]),
        json!([1, 1]),
        json!([1, 2, 3]),
        json!(["a", "b"]),
        json!([0, 255]),
        json!([256]),
        json!({}),
        json!({ "a": 1 }),
        json!({ "a": "x", "b": 2 }),
        json!({ "b": true }),
        json!({ "a": [1], "c": null }),
    ]
}

/// A schema of keywords the validation schema holds, with keys the validator ignores among
/// them, `depth` levels deep, whose `$ref`s reach the first `definitions` of the generated
/// definitions.
#[cfg(feature = "validation")]
pub(super) fn generated_schema(
    cases: &mut Cases,
    values: &[serde_json::Value],
    depth: usize,
    definitions: usize,
) -> serde_json::Value {
    use serde_json::json;
    let mut schema = serde_json::Map::new();
    let mut insert = |key: &str, value: serde_json::Value| {
        schema.insert(key.to_string(), value);
    };
    if definitions > 0 && cases.chance(15) {
        insert(
            "$ref",
            json!(format!("#/$defs/d{}", cases.below(definitions))),
        );
    }
    let types = [
        json!("string"),
        json!("integer"),
        json!("number"),
        json!("boolean"),
        json!("object"),
        json!("array"),
        json!("null"),
    ];
    if cases.chance(60) {
        let one = cases.pick(&types);
        insert(
            "type",
            if cases.chance(80) {
                one
            } else {
                json!([one, cases.pick(&types)])
            },
        );
    }
    if cases.chance(20) {
        insert("minLength", json!(cases.below(4)));
    }
    if cases.chance(20) {
        insert("maxLength", json!(cases.below(6)));
    }
    if cases.chance(12) {
        let patterns = [
            json!("^a"),
            json!("b$"),
            json!("^[a-z]+$"),
            json!("\\d"),
            json!("^\\w+$"),
        ];
        insert("pattern", cases.pick(&patterns));
    }
    if cases.chance(10) {
        let formats = [
            json!("date"),
            json!("email"),
            json!("ipv4"),
            json!("uri"),
            json!("time"),
        ];
        insert("format", cases.pick(&formats));
    }
    let bounds = [
        json!(-1),
        json!(0),
        json!(1),
        json!(1.5),
        json!(10),
        json!(255),
    ];
    for keyword in ["minimum", "maximum", "exclusiveMinimum", "exclusiveMaximum"] {
        if cases.chance(10) {
            insert(keyword, cases.pick(&bounds));
        }
    }
    if cases.chance(12) {
        let divisors = [json!(1), json!(2), json!(2.0), json!(0.5), json!(3)];
        insert("multipleOf", cases.pick(&divisors));
    }
    if cases.chance(10) {
        // Now and then an enum long enough to be looked up rather than scanned
        let members: Vec<serde_json::Value> = if cases.chance(30) {
            values
                .iter()
                .filter(|_| cases.chance(70))
                .cloned()
                .collect()
        } else {
            vec![cases.pick(values), cases.pick(values)]
        };
        insert("enum", serde_json::Value::Array(members));
    }
    if cases.chance(8) {
        insert("const", cases.pick(values));
    }
    if depth > 0 && cases.chance(25) {
        insert(
            "items",
            generated_schema(cases, values, depth - 1, definitions),
        );
    }
    if depth > 0 && cases.chance(10) {
        insert(
            "contains",
            generated_schema(cases, values, depth - 1, definitions),
        );
    }
    if cases.chance(12) {
        insert("minItems", json!(cases.below(3)));
    }
    if cases.chance(12) {
        insert("maxItems", json!(cases.below(4)));
    }
    if cases.chance(10) {
        insert("uniqueItems", json!(cases.chance(70)));
    }
    if cases.chance(6) {
        insert("byteArray", json!(true));
    }
    if depth > 0 && cases.chance(25) {
        let mut properties = serde_json::Map::new();
        for name in ["a", "b"] {
            if cases.chance(70) {
                properties.insert(
                    name.to_string(),
                    generated_schema(cases, values, depth - 1, definitions),
                );
            }
        }
        insert("properties", serde_json::Value::Object(properties));
    }
    if cases.chance(15) {
        let names = [json!("a"), json!("b"), json!("c")];
        insert("required", json!([cases.pick(&names)]));
    }
    if cases.chance(10) {
        insert("additionalProperties", json!(cases.chance(50)));
    }
    if cases.chance(8) {
        insert("minProperties", json!(cases.below(3)));
    }
    if cases.chance(8) {
        insert("maxProperties", json!(cases.below(3)));
    }
    if cases.chance(8) {
        insert("dependentRequired", json!({ "a": ["b"] }));
    }
    // Keys the validator ignores, some of them only where they stand alone
    if cases.chance(10) {
        insert("title", json!("t"));
    }
    if cases.chance(10) {
        insert("examples", json!([cases.pick(values)]));
    }
    if cases.chance(8) {
        insert("default", cases.pick(values));
    }
    if cases.chance(8) {
        insert("x-note", json!(1));
    }
    if cases.chance(6) {
        insert("then", json!(false));
    }
    if cases.chance(6) {
        insert("minContains", json!(2));
    }
    if cases.chance(6) {
        insert("additionalItems", json!(false));
    }
    serde_json::Value::Object(schema)
}

/// Every pattern a validation schema holds, at its root and in every schema a `$ref` reaches.
#[cfg(feature = "validation")]
fn held_patterns(schema: &ValidationSchema) -> BTreeSet<String> {
    let mut patterns = BTreeSet::new();
    let mut nodes: Vec<&SchemaNode> = vec![&schema.root];
    nodes.extend(schema.references.values().map(|node| node.as_ref()));
    while let Some(node) = nodes.pop() {
        if let Some(pattern) = node.string.as_deref().and_then(|s| s.pattern.as_ref()) {
            patterns.insert(pattern.clone());
        }
        if let Some(object) = node.object.as_deref() {
            nodes.extend(object.properties.iter().flatten().map(|(_, node)| node));
        }
        if let Some(array) = node.array.as_deref() {
            nodes.extend(array.items.as_deref());
            nodes.extend(array.contains.as_deref());
        }
    }
    patterns
}

/// Every pattern the `regex` crate compiles also passes the syntax check a native validator
/// is built with, so a type whose patterns registration compiled is built alike by a node
/// reading it back. Checked over every pattern of every contract corpus document type, each of
/// which compiles under the crate's default size limit, and over generated patterns.
#[cfg(feature = "validation")]
#[test]
fn should_parse_every_pattern_that_compiles() {
    use crate::serialization::PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted;
    use platform_value::string_encoding::{decode, Encoding};

    let platform_version = PlatformVersion::latest();
    let mut corpus_patterns = 0;
    for line in include_str!("../../../../../tests/fixtures/contract_corpus/mainnet.jsonl")
        .lines()
        .chain(include_str!("../../../../../tests/fixtures/contract_corpus/testnet.jsonl").lines())
    {
        let line: serde_json::Value =
            serde_json::from_str(line).expect("expected a JSON corpus line");
        let bytes = decode(
            line["data"].as_str().expect("expected contract bytes"),
            Encoding::Base64,
        )
        .expect("expected base64 contract bytes");
        let contract = DataContract::versioned_deserialize_trusted(&bytes, false, platform_version)
            .expect("expected a corpus contract to load");
        for name in contract.document_types().keys() {
            let schema = contract
                .document_type_validation_schema(name, platform_version)
                .expect("expected the validation schema");
            for pattern in held_patterns(&schema) {
                assert!(
                    validator_regex(&pattern).is_some(),
                    "{} {name}: `{pattern}` does not compile",
                    line["id"]
                );
                assert!(
                    validator_regex_parses(&pattern),
                    "{} {name}: `{pattern}` does not parse",
                    line["id"]
                );
                corpus_patterns += 1;
            }
        }
    }
    assert!(corpus_patterns > 0, "expected the corpus to hold patterns");

    let fragments = [
        "a",
        "b",
        ".",
        "^",
        "$",
        "|",
        "*",
        "+",
        "?",
        "{2}",
        "{2,}",
        "{2,1}",
        "{,3}",
        "{",
        "}",
        "(",
        ")",
        "(?:",
        "(?i)",
        "(?-u)",
        "(?-u:\\xFF)",
        "(?-u:.)",
        "(?<n>x)",
        "(?P<n>x)",
        "[",
        "]",
        "[a-z]",
        "[^0-9]",
        "[\\d-z]",
        "[[:alpha:]]",
        "[a&&b]",
        "[a--b]",
        "-",
        "\\",
        "\\d",
        "\\D",
        "\\w",
        "\\W",
        "\\s",
        "\\S",
        "\\cA",
        "\\cz",
        "\\c1",
        "\\c",
        "\\b",
        "\\B",
        "\\A",
        "\\z",
        "\\Q",
        "\\k<n>",
        "\\1",
        "\\101",
        "\\x41",
        "\\x{263A}",
        "\\u0041",
        "\\p{L}",
        "\\pN",
        "\\P{Lu}",
        "\\p{Greek}",
        "\\p{Foobar}",
        "(?=a)",
        "(?!a)",
        "(?<=a)",
    ];
    let mut cases = Cases(0x5eed_0f9a_77e2_a5c3);
    let (mut compiled, mut parsed_only, mut refused) = (0, 0, 0);
    for _ in 0..5_000 {
        let pattern: String = (0..=cases.below(6))
            .map(|_| fragments[cases.below(fragments.len())])
            .collect();
        let parses = validator_regex_parses(&pattern);
        if validator_regex(&pattern).is_some() {
            assert!(parses, "`{pattern}` compiles but does not parse");
            compiled += 1;
        } else if parses {
            parsed_only += 1;
        } else {
            refused += 1;
        }
    }
    assert!(
        compiled > 0 && parsed_only > 0 && refused > 0,
        "expected every outcome: {compiled} compiled, {parsed_only} only parsed, {refused} \
         neither"
    );
}

/// Protocol versions 15 and 16 build a document type's validator with the one generation of
/// the builder in two ways, each kept in its own slot of the type: protocol version 15
/// refuses a `type` that names an integer type, which protocol version 16 reads. What one
/// protocol version built and kept is never what the other reads, whichever asked first.
#[cfg(feature = "validation")]
#[test]
fn should_keep_the_validator_of_each_protocol_version_apart_whichever_is_built_first() {
    use crate::data_contract::config::DataContractConfig;
    use crate::data_contract::serialized_version::v1::DataContractInSerializationFormatV1;
    use platform_value::{platform_value, Identifier};

    let latest = PlatformVersion::latest();
    let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
    let contract = || {
        let format = DataContractInSerializationFormatV1 {
            id: Identifier::new([5; 32]),
            config: DataContractConfig::default_for_version(latest).expect("expected a config"),
            version: 1,
            owner_id: Identifier::new([6; 32]),
            schema_defs: None,
            document_schemas: [(
                "note".to_string(),
                platform_value!({
                    "type": "object",
                    "properties": { "count": { "type": "u8", "position": 0 } },
                    "additionalProperties": false,
                }),
            )]
            .into_iter()
            .collect(),
            created_at: None,
            updated_at: None,
            created_at_block_height: None,
            updated_at_block_height: None,
            created_at_epoch: None,
            updated_at_epoch: None,
            groups: Default::default(),
            tokens: Default::default(),
            keywords: Default::default(),
            description: None,
        };
        DataContract::try_from_platform_versioned(format.into(), false, &mut vec![], latest)
            .expect("expected the contract to build from its schemas")
    };
    let at = |contract: &DataContract, platform_version| {
        contract
            .document_type_validation_schema("note", platform_version)
            .map(|schema| schema.root.clone())
            .map_err(|error| error.to_string())
    };

    let first_at_15 = contract();
    let refused = at(&first_at_15, version_15).expect_err("expected the name refused at 15");
    let built = at(&first_at_15, latest).expect("expected the name read at 16");

    let first_at_16 = contract();
    assert_eq!(at(&first_at_16, latest).as_ref(), Ok(&built));
    assert_eq!(at(&first_at_16, version_15), Err(refused));
    // And asked again, each protocol version gives what it gave
    assert_eq!(at(&first_at_15, latest), Ok(built));
}
