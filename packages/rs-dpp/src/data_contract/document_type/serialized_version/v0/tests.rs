use super::index::StoredIndex;
use super::nested::MAX_STORED_RULE_DECODE_DEPTH;
use super::property::{measure_stored_properties, stored_properties};
use super::rules::StoredRule;
use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
use crate::data_contract::document_type::property::DocumentPropertyType;
use crate::data_contract::document_type::property_constraints::PropertyConstraint;
use crate::data_contract::document_type::ContractSchemaDefinitions;
use crate::data_contract::document_type::{ContestedIndexFieldMatch, Index, LazyRegex};
use crate::data_contract::serialized_version::test_storage::contract_of_schemas;
use crate::tests::fixtures::{get_data_contract_fixture, get_dpns_data_contract_fixture};
use bincode::enc::write::SizeWriter;
use bincode::error::DecodeError;
use platform_serialization::PLATFORM_BINCODE_CONFIG;
use platform_version::version::PlatformVersion;
use serde_json::json;

/// `present` under `depth` negations.
fn negated(depth: usize) -> PropertyConstraint {
    let mut rule = PropertyConstraint::Present("name".to_string());
    for _ in 0..depth {
        rule = PropertyConstraint::Not(Box::new(rule));
    }
    rule
}

/// `rule` stored, encoded, and decoded with the untrusted decoder, as from a proof.
fn round_trip(rule: &PropertyConstraint) -> Result<PropertyConstraint, DecodeError> {
    let config = PLATFORM_BINCODE_CONFIG;
    let bytes = bincode::encode_to_vec(StoredRule::from(rule), config)
        .expect("expected the rule to encode");
    bincode::borrow_decode_from_slice_untrusted::<StoredRule, _>(&bytes, config)
        .map(|(stored, _)| stored.into())
}

/// A stored rule decodes as deep as the rule parser admits one, `not`s included, and no deeper:
/// a parse places each nested condition one level deeper, up to
/// `MAX_PROPERTY_CONSTRAINT_PARSE_DEPTH`.
#[test]
fn should_refuse_a_stored_rule_nested_deeper_than_the_rule_grammar_admits() {
    let deepest = negated(MAX_STORED_RULE_DECODE_DEPTH);
    assert_eq!(
        round_trip(&deepest).expect("expected it to decode"),
        deepest
    );

    let error = round_trip(&negated(MAX_STORED_RULE_DECODE_DEPTH + 1))
        .expect_err("expected decoding to refuse it");
    assert!(error.to_string().contains("rule nesting depth"), "{error}");

    // The depth is back to zero: the next decode on this thread works
    assert_eq!(
        round_trip(&deepest).expect("expected it to decode"),
        deepest
    );
}

/// A contested field's regex is read back uncompiled, as the schema parser keeps it, and
/// compiles on its first match: reading a stored type compiles none of its patterns. A pattern
/// that does not compile, which registration refuses so state never holds, reads back and
/// matches nothing.
#[test]
fn should_read_back_a_stored_contested_regex_without_compiling_it() {
    let contract =
        get_dpns_data_contract_fixture(None, 0, PlatformVersion::latest().protocol_version)
            .data_contract_owned();
    let index = contract
        .document_types()
        .values()
        .flat_map(|document_type| document_type.indexes().values())
        .find(|index| index.contested_index.is_some())
        .cloned()
        .expect("expected DPNS to have a contested index");
    let regex = |index: &Index| {
        index
            .contested_index
            .as_ref()
            .expect("expected the contested index")
            .field_matches
            .values()
            .find_map(|field_match| match field_match {
                ContestedIndexFieldMatch::Regex(regex) => Some(regex.clone()),
                ContestedIndexFieldMatch::PositiveIntegerMatch(_) => None,
            })
            .expect("expected a contested regex")
    };

    let read_back = Index::from(StoredIndex::from(&index));
    assert_eq!(read_back, index);
    let read_back_regex = regex(&read_back);
    assert!(!read_back_regex.is_compiled());
    assert!(read_back_regex.is_match("dash"));
    assert!(read_back_regex.is_compiled());

    let mut broken = index;
    let contested = broken
        .contested_index
        .as_mut()
        .expect("expected the contested index");
    let field = contested
        .field_matches
        .keys()
        .next()
        .expect("expected a contested field")
        .clone();
    contested.field_matches.insert(
        field,
        ContestedIndexFieldMatch::Regex(LazyRegex::new("(".to_string())),
    );
    let broken_regex = regex(&Index::from(StoredIndex::from(&broken)));
    assert!(!broken_regex.is_match("("));
}

/// A type indexing a typed array reads back with the index structure its parse built: the
/// levels named after the array stamped with its `maxItems`, from the fan-out the stored form
/// holds resolved.
#[test]
fn should_read_back_an_indexed_typed_array_with_the_index_structure_its_parse_built() {
    use crate::data_contract::config::DataContractConfig;
    use crate::data_contract::document_type::serialized_version::DocumentTypeInSerializationFormat;
    use crate::data_contract::document_type::DocumentType;
    use platform_value::{platform_value, Identifier};
    use std::collections::BTreeMap;

    let platform_version = PlatformVersion::latest();
    let config = DataContractConfig::default_for_version(platform_version)
        .expect("expected a default config");
    let schema = platform_value!({
        "type": "object",
        "properties": {
            "hashtags": {
                "type": "array",
                "maxItems": 10,
                "items": { "type": "string", "minLength": 1, "maxLength": 61 },
                "position": 0
            },
            "language": { "type": "string", "maxLength": 2, "position": 1 }
        },
        "required": ["$createdAt"],
        "indices": [
            { "name": "byHashtagTime", "properties": [{ "hashtags": "asc" }, { "$createdAt": "asc" }] },
            { "name": "byLanguageHashtag", "properties": [{ "language": "asc" }, { "hashtags": "asc" }] }
        ],
        "additionalProperties": false
    });
    let contract_id = Identifier::new([1; 32]);
    let document_type = DocumentType::try_from_schema(
        contract_id,
        1,
        config.version(),
        "post",
        schema.clone(),
        None,
        &BTreeMap::new(),
        &config,
        true,
        &mut vec![],
        platform_version,
    )
    .expect("expected the type to parse");

    let read_back = DocumentTypeInSerializationFormat::try_from_document_type(
        document_type.as_ref(),
        ContractSchemaDefinitions::None,
        platform_version,
    )
    .expect("expected the type to compile")
    .into_document_type("post", contract_id, schema)
    .expect("expected the type to read back");

    assert_eq!(read_back.index_structure(), document_type.index_structure());
    let index_structure = read_back.index_structure();
    let by_hashtag = index_structure
        .sub_levels()
        .get("hashtags")
        .expect("expected the hashtags level");
    assert_eq!(by_hashtag.indexed_array_max_items(), Some(10));
    let under_language = index_structure
        .sub_levels()
        .get("language")
        .and_then(|level| level.sub_levels().get("hashtags"))
        .expect("expected the hashtags level under language");
    assert_eq!(under_language.indexed_array_max_items(), Some(10));
}

/// Generation 0 rebuilds index structures with index structure builder 0: every protocol
/// version selecting it selects that builder, and one selecting another builder cannot write
/// it. A generation the version selects that this software does not know writes nothing.
#[test]
fn should_write_stored_generation_0_only_with_index_structure_builder_0() {
    use crate::data_contract::document_type::serialized_version::DocumentTypeInSerializationFormat;
    use platform_version::version::PLATFORM_VERSIONS;

    for platform_version in PLATFORM_VERSIONS {
        let contract_versions = &platform_version.dpp.contract_versions;
        if contract_versions.contract_storage_document_type_version == 0 {
            assert_eq!(
                contract_versions
                    .document_type_versions
                    .index_versions
                    .index_levels_from_indices,
                0,
                "protocol version {}",
                platform_version.protocol_version
            );
        }
    }

    let contract =
        get_dpns_data_contract_fixture(None, 0, PlatformVersion::latest().protocol_version)
            .data_contract_owned();
    let document_type = contract
        .document_types()
        .values()
        .next()
        .expect("expected a document type");
    let compile = |platform_version: &PlatformVersion| {
        DocumentTypeInSerializationFormat::try_from_document_type(
            document_type.as_ref(),
            contract.contract_definitions(),
            platform_version,
        )
    };
    compile(PlatformVersion::latest()).expect("expected the type to compile");

    let mut other_index_builder = PlatformVersion::latest().clone();
    other_index_builder
        .dpp
        .contract_versions
        .document_type_versions
        .index_versions
        .index_levels_from_indices = 1;
    let error = compile(&other_index_builder).expect_err("expected the write to be refused");
    assert!(
        error.to_string().contains("index_levels_from_indices"),
        "{error}"
    );

    let mut unknown_generation = PlatformVersion::latest().clone();
    unknown_generation
        .dpp
        .contract_versions
        .contract_storage_document_type_version = 2;
    assert!(compile(&unknown_generation).is_err());
}

#[test]
fn should_preserve_boolean_deletion_bytes_and_refuse_erasable_storage_without_history() {
    use super::StoredDeletion;
    for (flag, policy) in [
        (false, StoredDeletion::NotDeletable),
        (true, StoredDeletion::Deletable),
    ] {
        assert_eq!(
            bincode::encode_to_vec(flag, PLATFORM_BINCODE_CONFIG).unwrap(),
            bincode::encode_to_vec(policy, PLATFORM_BINCODE_CONFIG).unwrap()
        );
    }
    let policy = StoredDeletion::of(true, true).unwrap();
    assert_eq!(policy.into_parts(true).unwrap(), (true, true));
    assert!(policy.into_parts(false).is_err());
    assert!(StoredDeletion::of(false, true).is_err());
}

/// A total matching a key by the elements of an array of the document, parsed from protocol
/// version 15, reads back from its stored form as it was parsed.
#[test]
fn should_read_back_a_total_matched_by_the_elements_of_an_array() {
    use crate::data_contract::document_type::property_constraints::{
        parse_property_constraints, EqualityKind,
    };
    use platform_value::platform_value;

    let schema = platform_value!({
        "type": "object",
        "propertyConstraints": {
            "noBannedTags": {
                "equal": [{ "countOf": ["bannedTag", { "tag": { "in": "tags" } }] }, 0]
            }
        }
    });
    let rule = parse_property_constraints(
        &schema,
        "post",
        &|_| Some(EqualityKind::Text),
        PlatformVersion::latest(),
    )
    .expect("expected the rule to parse")
    .remove("noBannedTags")
    .expect("expected the rule under its name");
    assert_eq!(rule.aggregate_reads()[0].elements_path(), Some("tags"));
    assert_eq!(
        round_trip(&rule).expect("expected the rule to decode"),
        rule
    );
}

/// The measure of a document type's stored properties, taken one property at a time, counts
/// the bytes its stored property map encodes to: for the nested and the flattened properties
/// of every document type of three contracts, one with an object nested in an object and an
/// array of allowed values.
#[test]
fn should_measure_stored_properties_as_the_bytes_their_stored_map_encodes_to() {
    let platform_version = PlatformVersion::latest();
    let nested = contract_of_schemas(
        65,
        1,
        json!({
            "item": {
                "type": "object",
                "properties": {
                    "outer": {
                        "type": "object",
                        "properties": {
                            "inner": {
                                "type": "object",
                                "properties": { "v": { "type": "integer", "position": 0 } },
                                "additionalProperties": false,
                                "position": 0,
                            },
                        },
                        "additionalProperties": false,
                        "position": 0,
                    },
                    "tags": {
                        "type": "array",
                        "maxItems": 3,
                        "uniqueItems": true,
                        "items": { "type": "string", "maxLength": 20, "enum": ["spam", "abuse"] },
                        "position": 1,
                    },
                },
                "additionalProperties": false,
            },
        }),
        None,
        true,
    )
    .expect("expected the contract to build from its schema");
    assert!(nested.document_types()["item"]
        .properties()
        .values()
        .any(|property| matches!(property.property_type, DocumentPropertyType::Object(_))));
    let contracts = [
        get_dpns_data_contract_fixture(None, 0, platform_version.protocol_version)
            .data_contract_owned(),
        get_data_contract_fixture(None, 0, platform_version.protocol_version).data_contract_owned(),
        nested,
    ];
    let mut measured_maps = 0;
    for contract in &contracts {
        for document_type in contract.document_types().values() {
            for properties in [
                document_type.properties(),
                document_type.flattened_properties(),
            ] {
                let mut size = SizeWriter::default();
                measure_stored_properties(properties, &mut size)
                    .expect("expected to measure the properties");
                assert_eq!(
                    size.bytes_written,
                    bincode::encode_to_vec(stored_properties(properties), PLATFORM_BINCODE_CONFIG)
                        .expect("expected the stored properties to encode")
                        .len(),
                    "{}",
                    document_type.name()
                );
                measured_maps += 1;
            }
        }
    }
    assert!(measured_maps >= 8, "{measured_maps}");
}
