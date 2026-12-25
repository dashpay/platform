use super::{ContractKeptAsStored, StoredContractAsDefinitions};
use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
use crate::data_contract::associated_token::token_configuration::TokenConfiguration;
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
use crate::data_contract::document_type::array::ArrayItemConstraints;
use crate::data_contract::document_type::property_constraints::DocumentSystemValues;
use crate::data_contract::document_type::{DocumentProperty, DocumentPropertyType};
use crate::data_contract::methods::validate_document::DataContractDocumentValidationMethodsV0;
use crate::data_contract::serialized_version::v1::DataContractInSerializationFormatV1;
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
use crate::data_contract::DataContract;
use crate::serialization::PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted;
use crate::tests::fixtures::get_data_contract_fixture;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use assert_matches::assert_matches;
use indexmap::IndexMap;
use platform_serialization::PLATFORM_BINCODE_CONFIG;
use platform_value::string_encoding::{decode, Encoding};
use platform_value::{platform_value, Identifier, Value};
use std::collections::BTreeMap;

/// The last protocol version that stores a contract with its schemas alone.
const SCHEMAS_VERSION: u32 = 14;

/// The protocol version that stores a contract with its schemas and its compiled document types.
const COMPILED_VERSION: u32 = 15;

fn version(protocol_version: u32) -> &'static PlatformVersion {
    PlatformVersion::get(protocol_version).expect("expected the protocol version")
}

/// The fixture contract, the same one at each call, as a node at `protocol_version` stores
/// it.
fn fixture_stored_at(protocol_version: u32) -> Vec<u8> {
    get_data_contract_fixture(Some(Identifier::from([8; 32])), 0, protocol_version)
        .data_contract_owned()
        .serialize_to_storage_bytes(version(protocol_version))
        .expect("expected the fixture to be stored")
}

fn encoded(format: DataContractInSerializationFormat) -> Vec<u8> {
    bincode::encode_to_vec(format, PLATFORM_BINCODE_CONFIG).expect("expected the format to encode")
}

fn decoded(bytes: &[u8]) -> DataContractInSerializationFormat {
    bincode::decode_from_slice(bytes, PLATFORM_BINCODE_CONFIG)
        .expect("expected the bytes to decode")
        .0
}

/// A contract stored with its schemas alone (format version 1), of the document types
/// `document_schemas` and the `$defs` `schema_defs`.
fn stored_with_schemas(
    document_schemas: BTreeMap<String, Value>,
    schema_defs: Option<BTreeMap<String, Value>>,
) -> Vec<u8> {
    let latest = PlatformVersion::latest();
    encoded(DataContractInSerializationFormat::V1(
        DataContractInSerializationFormatV1 {
            id: Identifier::from([7; 32]),
            config: DataContractConfig::default_for_version(latest).expect("expected a config"),
            version: 1,
            owner_id: Identifier::from([8; 32]),
            schema_defs,
            document_schemas,
            created_at: None,
            updated_at: None,
            created_at_block_height: None,
            updated_at_block_height: None,
            created_at_epoch: None,
            updated_at_epoch: None,
            groups: BTreeMap::new(),
            tokens: BTreeMap::new(),
            keywords: vec![],
            description: None,
        },
    ))
}

fn outcome_of(stored: &[u8]) -> StoredContractAsDefinitions {
    DataContract::stored_bytes_as_definitions(stored, PlatformVersion::latest())
        .expect("expected the latest protocol version to store definitions")
}

fn kept(stored: &[u8]) -> ContractKeptAsStored {
    match outcome_of(stored) {
        StoredContractAsDefinitions::Kept(kept) => kept,
        outcome => panic!("expected the contract to be kept as stored: {outcome:?}"),
    }
}

/// A contract stored with its schemas, alone or beside its compiled document types, is
/// rewritten to the same bytes from either: format version 3, which a node reads back as the
/// contract the stored bytes hold, held as definitions. Rewriting those bytes again changes
/// nothing.
#[test]
fn should_rewrite_a_contract_stored_with_its_schemas_to_its_definitions() {
    let latest = PlatformVersion::latest();
    let from_schemas = fixture_stored_at(SCHEMAS_VERSION);
    let from_compiled = fixture_stored_at(COMPILED_VERSION);
    assert_matches!(
        decoded(&from_schemas),
        DataContractInSerializationFormat::V1(_)
    );
    assert_matches!(
        decoded(&from_compiled),
        DataContractInSerializationFormat::V2(_)
    );

    let StoredContractAsDefinitions::Rewritten(rewritten) = outcome_of(&from_schemas) else {
        panic!("expected the contract stored with its schemas to be rewritten");
    };
    assert_eq!(
        outcome_of(&from_compiled),
        StoredContractAsDefinitions::Rewritten(rewritten.clone())
    );
    assert_matches!(
        decoded(&rewritten),
        DataContractInSerializationFormat::V3(_)
    );

    let read_back = DataContract::versioned_deserialize_trusted(&rewritten, false, latest)
        .expect("expected the rewritten bytes to be read back");
    assert!(read_back.is_held_as_definitions());
    for stored in [&from_schemas, &from_compiled] {
        let loaded = DataContract::versioned_deserialize_trusted(stored, false, latest)
            .expect("expected the stored bytes to load");
        assert!(!loaded.is_held_as_definitions());
        assert!(read_back.declares_the_same_as(&loaded, latest));
    }
    assert_eq!(
        read_back
            .serialize_to_storage_bytes(latest)
            .expect("expected the contract read back to be stored"),
        rewritten
    );
    assert_eq!(
        outcome_of(&rewritten),
        StoredContractAsDefinitions::AlreadyDefinitions
    );
}

/// Only a protocol version that stores a contract as its definitions has something to
/// rewrite a stored contract to.
#[test]
fn should_refuse_a_protocol_version_that_does_not_store_definitions() {
    for protocol_version in [SCHEMAS_VERSION, COMPILED_VERSION] {
        assert_matches!(
            DataContract::stored_bytes_as_definitions(
                &fixture_stored_at(protocol_version),
                version(protocol_version),
            ),
            Err(ProtocolError::UnknownVersionMismatch { known_versions, .. })
                if known_versions == vec![3]
        );
    }
}

#[test]
fn should_keep_bytes_that_do_not_decode_as_a_contract() {
    assert_matches!(kept(&[0xff; 12]), ContractKeptAsStored::DoesNotDecode(_));
    assert_matches!(kept(&[]), ContractKeptAsStored::DoesNotDecode(_));
}

/// A document type of one string property, with `extra` among the property's keywords.
fn note_schema(extra: Option<(&str, Value)>) -> Value {
    let mut property = vec![
        (
            Value::Text("type".to_string()),
            Value::Text("string".to_string()),
        ),
        (Value::Text("maxLength".to_string()), Value::U64(63)),
        (Value::Text("position".to_string()), Value::U64(0)),
    ];
    if let Some((keyword, value)) = extra {
        property.push((Value::Text(keyword.to_string()), value));
    }
    platform_value!({
        "type": "object",
        "properties": { "label": Value::Map(property) },
        "additionalProperties": false,
    })
}

/// A node reads a stored schema holding a keyword it does not know and passes over the
/// keyword. A typed definition has no place for it, so the contract is kept as stored, and
/// one without the keyword is rewritten.
#[test]
fn should_keep_a_contract_whose_schema_reads_as_no_definition() {
    let stored = |extra| {
        stored_with_schemas(
            [("note".to_string(), note_schema(extra))]
                .into_iter()
                .collect(),
            None,
        )
    };
    assert_matches!(
        outcome_of(&stored(None)),
        StoredContractAsDefinitions::Rewritten(_)
    );

    let with_unknown_keyword = stored(Some(("notAKeyword", Value::Bool(true))));
    DataContract::versioned_deserialize_trusted(
        &with_unknown_keyword,
        false,
        PlatformVersion::latest(),
    )
    .expect("expected a node to read the stored contract");
    let kept = kept(&with_unknown_keyword);
    assert_matches!(
        &kept,
        ContractKeptAsStored::ReadsAsNoDefinition(error) if error.contains("note"),
        "{kept}"
    );
}

/// A `$ref` to a place inside a definition of the contract resolves for the readers of a
/// schema, and names no definition for the readers of typed definitions: the contract reads
/// as definitions that build no contract, for the reader of a proof, which is asked first,
/// as for a node, and is kept as stored.
#[test]
fn should_keep_a_contract_whose_definitions_build_no_contract() {
    let schema_defs: BTreeMap<String, Value> = [(
        "wrapper".to_string(),
        platform_value!({
            "type": "object",
            "properties": {
                "inner": { "type": "string", "maxLength": 63u64, "position": 0u64 },
            },
            "additionalProperties": false,
        }),
    )]
    .into_iter()
    .collect();
    let document_schemas: BTreeMap<String, Value> = [(
        "note".to_string(),
        platform_value!({
            "type": "object",
            "properties": {
                "label": { "$ref": "#/$defs/wrapper/properties/inner", "position": 0u64 },
            },
            "additionalProperties": false,
        }),
    )]
    .into_iter()
    .collect();
    let stored = stored_with_schemas(document_schemas, Some(schema_defs));
    DataContract::versioned_deserialize_trusted(&stored, false, PlatformVersion::latest())
        .expect("expected a node to read the stored contract");
    let kept = kept(&stored);
    assert_matches!(
        &kept,
        ContractKeptAsStored::NotReadFromAProof(refusal)
            if refusal.contains("does not name a definition of the contract"),
        "{kept}"
    );
}

/// A contract stored compiled is read back from its compiled document types. Where one of
/// them is not what the type's definition builds, the contract is kept as stored: rewriting
/// it would change the document type a node reads.
#[test]
fn should_keep_a_contract_whose_compiled_document_type_is_not_what_its_definition_builds() {
    let DataContractInSerializationFormat::V2(mut compiled) =
        decoded(&fixture_stored_at(COMPILED_VERSION))
    else {
        panic!("expected protocol version 15 to store the contract compiled");
    };
    let mut names = compiled.document_types.keys().cloned();
    let (first, second) = (
        names.next().expect("expected a document type"),
        names.next().expect("expected a second document type"),
    );
    let first_compiled = compiled.document_types[&first].clone();
    let second_compiled = compiled.document_types[&second].clone();
    assert_ne!(first_compiled, second_compiled);
    compiled
        .document_types
        .insert(first.clone(), second_compiled);
    compiled.document_types.insert(second, first_compiled);

    let kept = kept(&encoded(DataContractInSerializationFormat::V2(compiled)));
    assert_matches!(
        &kept,
        ContractKeptAsStored::BuildsAnotherDocumentType { document_type, error: None }
            if *document_type == first,
        "{kept}"
    );
}

/// A contract stored before protocol version 15 was held to no size of its compiled document
/// types, and one stored before 16 to no size of its definitions. One over either stays as
/// stored: a node could not store it again as definitions.
#[test]
fn should_keep_a_contract_over_a_size_a_stored_contract_is_held_to() {
    let stored = fixture_stored_at(SCHEMAS_VERSION);
    let StoredContractAsDefinitions::Rewritten(rewritten) = outcome_of(&stored) else {
        panic!("expected the contract to be rewritten under the sizes of the protocol version");
    };
    let outcome_under = |platform_version: &PlatformVersion| {
        DataContract::stored_bytes_as_definitions(&stored, platform_version)
            .expect("expected the protocol version to store definitions")
    };

    let mut exact = PlatformVersion::latest().clone();
    exact.dpp.contract_versions.max_serialized_size = rewritten.len() as u32;
    assert_eq!(
        outcome_under(&exact),
        StoredContractAsDefinitions::Rewritten(rewritten.clone())
    );
    let mut one_under = exact.clone();
    one_under.dpp.contract_versions.max_serialized_size = rewritten.len() as u32 - 1;
    assert_eq!(
        outcome_under(&one_under),
        StoredContractAsDefinitions::Kept(ContractKeptAsStored::PastSerializedSizeCap {
            size: rewritten.len() as u64,
            max_size: rewritten.len() as u64 - 1,
        })
    );

    let mut tiny_compiled = PlatformVersion::latest().clone();
    tiny_compiled.system_limits.max_compiled_contract_size = Some(rewritten.len() as u32);
    assert_matches!(
        outcome_under(&tiny_compiled),
        StoredContractAsDefinitions::Kept(ContractKeptAsStored::PastCompiledSizeCap {
            size,
            max_size,
        }) if max_size == rewritten.len() as u64 && size > max_size
    );

    // Far over the cap, the build that stops once the document types compile past it is the
    // one that refuses the contract, after its first document types and before the build
    // that builds them all
    let mut far_under = PlatformVersion::latest().clone();
    far_under.system_limits.max_compiled_contract_size = Some(100);
    assert_matches!(
        outcome_under(&far_under),
        StoredContractAsDefinitions::Kept(ContractKeptAsStored::NotReadFromAProof(refusal))
            if refusal.contains("document types compile to at least")
                && refusal.contains("over the 100 bytes")
    );
}

/// A contract of tokens alone, stored with its schemas, whose `$defs` are `schema_defs`.
fn tokens_alone_stored_with(schema_defs: Option<BTreeMap<String, Value>>) -> Vec<u8> {
    let DataContractInSerializationFormat::V1(mut format) =
        decoded(&stored_with_schemas(BTreeMap::new(), schema_defs))
    else {
        panic!("expected format version 1");
    };
    format.tokens.insert(
        0,
        TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive()),
    );
    encoded(DataContractInSerializationFormat::V1(format))
}

/// The rules of registration do not check the `$defs` of a contract with no document type
/// from its schemas, and hold them to the rules of a document type from its definitions. A
/// contract of tokens alone with a definition those rules refuse, which no document type
/// uses, is read under full validation from its schemas, and would be refused from its
/// definitions: a client reading it that way would lose a contract it read before the
/// rewrite. It is kept as stored. With a definition the rules admit it is rewritten.
#[test]
fn should_keep_a_contract_a_validated_read_admits_from_its_schemas_and_not_its_definitions() {
    let latest = PlatformVersion::latest();
    let with_definition = |definition: Value| {
        tokens_alone_stored_with(Some(
            [("word".to_string(), definition)].into_iter().collect(),
        ))
    };

    let refused_as_a_definition =
        with_definition(platform_value!({ "type": "string", "maxBytes": 0u64 }));
    DataContract::versioned_deserialize_trusted(&refused_as_a_definition, true, latest)
        .expect("expected the rules of registration to admit the contract from its schemas");
    let kept = kept(&refused_as_a_definition);
    assert_matches!(
        &kept,
        ContractKeptAsStored::RefusedFromDefinitionsUnderRegistrationRules(refusal)
            if refusal.contains("$defs.word"),
        "{kept}"
    );

    let admitted = with_definition(platform_value!({ "type": "string", "maxLength": 5u64 }));
    let StoredContractAsDefinitions::Rewritten(rewritten) = outcome_of(&admitted) else {
        panic!("expected a contract the rules admit in both forms to be rewritten");
    };
    DataContract::versioned_deserialize_trusted(&rewritten, true, latest)
        .expect("expected the rules of registration to admit the rewritten contract");
}

/// A contract the rules of registration refuse today in both forms, as some contracts
/// registered under earlier rules are, is rewritten: a validated read of it is refused before
/// the rewrite and after it, and every other reader gets the same contract.
#[test]
fn should_rewrite_a_contract_a_validated_read_refuses_in_both_forms() {
    let latest = PlatformVersion::latest();
    // A document type of more properties than the rules of registration admit is read
    // without validation, and refused under them from a schema and from a definition
    let properties: Vec<(Value, Value)> = (0..101u64)
        .map(|position| {
            (
                Value::Text(format!("p{position}")),
                platform_value!({ "type": "string", "maxLength": 63u64, "position": position }),
            )
        })
        .collect();
    let stored = stored_with_schemas(
        [(
            "note".to_string(),
            platform_value!({
                "type": "object",
                "properties": Value::Map(properties),
                "additionalProperties": false,
            }),
        )]
        .into_iter()
        .collect(),
        None,
    );
    DataContract::versioned_deserialize_trusted(&stored, true, latest)
        .expect_err("expected the rules of registration to refuse the contract from its schemas");
    let StoredContractAsDefinitions::Rewritten(rewritten) = outcome_of(&stored) else {
        panic!(
            "expected the contract to be rewritten: {:?}",
            outcome_of(&stored)
        );
    };
    DataContract::versioned_deserialize_trusted(&rewritten, true, latest).expect_err(
        "expected the rules of registration to refuse the contract from its definitions",
    );
    DataContract::versioned_deserialize_trusted(&rewritten, false, latest)
        .expect("expected a node to read the rewritten contract");
}

/// Definitions take more bytes than the schemas they stand for only where there is next to
/// nothing to declare. A contract with no document type whose `$defs` are empty, as one
/// mainnet contract of tokens alone is, takes one byte more as definitions, and is rewritten
/// all the same: the rewrite charges and refunds nothing, for the bytes it frees as for a
/// byte it adds. Without the empty `$defs` it holds no schema at all and is rewritten to the
/// same number of bytes.
#[test]
fn should_rewrite_a_contract_whose_definitions_take_a_byte_more_than_it_is_stored_in() {
    let latest = PlatformVersion::latest();
    let with_empty_defs = tokens_alone_stored_with(Some(BTreeMap::new()));
    let StoredContractAsDefinitions::Rewritten(rewritten) = outcome_of(&with_empty_defs) else {
        panic!(
            "expected the contract to be rewritten: {:?}",
            outcome_of(&with_empty_defs)
        );
    };
    assert_eq!(rewritten.len(), with_empty_defs.len() + 1);
    let loaded = DataContract::versioned_deserialize_trusted(&with_empty_defs, false, latest)
        .expect("expected a node to read the stored contract");
    let read_back = DataContract::versioned_deserialize_trusted(&rewritten, false, latest)
        .expect("expected a node to read the rewritten contract");
    assert!(read_back.is_held_as_definitions());
    assert!(read_back.declares_the_same_as(&loaded, latest));

    let without_defs = tokens_alone_stored_with(None);
    let StoredContractAsDefinitions::Rewritten(rewritten) = outcome_of(&without_defs) else {
        panic!("expected a contract that declares nothing to be rewritten");
    };
    assert_eq!(rewritten.len(), without_defs.len());
}

/// A contract stored with its schemas whose one document type holds typed arrays of
/// integers, the constraints of their elements written as signed integers, as two testnet
/// contracts write them: `amounts` and `inner.amounts` between `minimum` and a `maximum`,
/// and `choices` of an `enum`.
fn stored_with_typed_arrays_of(minimum: i64) -> Vec<u8> {
    let amounts = |position: i64| {
        platform_value!({
            "type": "array",
            "position": Value::I64(position),
            "minItems": Value::I64(1),
            "maxItems": Value::I64(4),
            "items": {
                "type": "integer",
                "minimum": Value::I64(minimum),
                "maximum": Value::I64(2_100_000_000_000_000),
            },
        })
    };
    stored_with_schemas(
        [(
            "note".to_string(),
            platform_value!({
                "type": "object",
                "properties": {
                    "amounts": amounts(0),
                    "choices": {
                        "type": "array",
                        "position": Value::I64(1),
                        "maxItems": Value::I64(4),
                        "items": {
                            "type": "integer",
                            "enum": [Value::I64(1), Value::I64(5), Value::I64(10)],
                        },
                    },
                    "inner": {
                        "type": "object",
                        "position": Value::I64(2),
                        "properties": { "amounts": amounts(0) },
                        "additionalProperties": false,
                    },
                },
                "additionalProperties": false,
            }),
        )]
        .into_iter()
        .collect(),
        None,
    )
}

/// The constraints of the elements of the typed array `name` of the contract's one document
/// type.
fn element_constraints(contract: &DataContract, name: &str) -> ArrayItemConstraints {
    let document_type = contract
        .document_type_for_name("note")
        .expect("expected the document type");
    let property = document_type
        .flattened_properties()
        .get(name)
        .unwrap_or_else(|| panic!("expected the property {name}"));
    match &property.property_type {
        DocumentPropertyType::TypedArray(typed_array) => typed_array.item_constraints.clone(),
        other => panic!("expected {name} to be a typed array, found {other:?}"),
    }
}

/// A schema may hold a constraint of a typed array's elements, a `minimum`, a `maximum` or a
/// member of an `enum`, as a signed integer where the elements are unsigned. A typed
/// definition holds a number of zero or more as unsigned, so the document type built from the
/// definition holds the same numbers in another kind of integer than the one built from the
/// schema. Nothing reads the kind: the contract is rewritten, the two are the same contract,
/// and every document is judged alike by both.
#[test]
fn should_rewrite_a_contract_whose_typed_array_constraints_are_written_as_signed_integers() {
    let latest = PlatformVersion::latest();
    let stored = stored_with_typed_arrays_of(1);
    let StoredContractAsDefinitions::Rewritten(rewritten) = outcome_of(&stored) else {
        panic!(
            "expected the contract to be rewritten: {:?}",
            outcome_of(&stored)
        );
    };
    let loaded = DataContract::versioned_deserialize_trusted(&stored, false, latest)
        .expect("expected a node to read the stored contract");
    let read_back = DataContract::versioned_deserialize_trusted(&rewritten, false, latest)
        .expect("expected a node to read the rewritten contract");
    assert!(!loaded.is_held_as_definitions());
    assert!(read_back.is_held_as_definitions());

    // The case: the same numbers, signed from the schema and unsigned from the definition
    for name in ["amounts", "inner.amounts"] {
        let from_schema = element_constraints(&loaded, name);
        let from_definition = element_constraints(&read_back, name);
        assert_eq!(from_schema.minimum, Some(Value::I64(1)), "{name}");
        assert_eq!(from_definition.minimum, Some(Value::U64(1)), "{name}");
        assert_eq!(
            from_schema.maximum,
            Some(Value::I64(2_100_000_000_000_000)),
            "{name}"
        );
        assert_eq!(
            from_definition.maximum,
            Some(Value::U64(2_100_000_000_000_000)),
            "{name}"
        );
    }
    assert_eq!(
        element_constraints(&loaded, "choices").allowed_values,
        Some(vec![Value::I64(1), Value::I64(5), Value::I64(10)])
    );
    assert_eq!(
        element_constraints(&read_back, "choices").allowed_values,
        Some(vec![Value::U64(1), Value::U64(5), Value::U64(10)])
    );

    // The two are one contract, whichever is asked: the stored one, which leaves the types
    // of its integer properties to their bounds, is compared with those types named, as the
    // definitions name them
    assert!(read_back.declares_the_same_as(&loaded, latest));
    assert!(loaded.declares_the_same_as(&read_back, latest));
    let named = loaded
        .naming_integer_types(latest)
        .expect("expected the stored contract to name its integer types");
    assert!(read_back.declares_the_same_as(&named, latest));
    assert!(named.declares_the_same_as(&read_back, latest));

    // And a document is admitted by both or refused by both
    let judged = |contract: &DataContract, properties: Value| {
        contract
            .validate_document_properties(
                "note",
                properties,
                &DocumentSystemValues::default(),
                latest,
            )
            .expect("expected the document to be judged")
            .is_valid()
    };
    for (properties, admitted) in [
        (platform_value!({ "amounts": [1u64] }), true),
        (
            platform_value!({ "amounts": [1u64, 2_100_000_000_000_000u64] }),
            true,
        ),
        (platform_value!({ "amounts": [0u64] }), false),
        (
            platform_value!({ "amounts": [2_100_000_000_000_001u64] }),
            false,
        ),
        (platform_value!({ "choices": [5u64, 10u64] }), true),
        (platform_value!({ "choices": [7u64] }), false),
        (platform_value!({ "inner": { "amounts": [1u64] } }), true),
        (platform_value!({ "inner": { "amounts": [0u64] } }), false),
    ] {
        assert_eq!(
            judged(&loaded, properties.clone()),
            admitted,
            "from the schemas: {properties}"
        );
        assert_eq!(
            judged(&read_back, properties.clone()),
            admitted,
            "from the definitions: {properties}"
        );
    }

    // Another number is another contract
    let with_another_minimum =
        DataContract::versioned_deserialize_trusted(&stored_with_typed_arrays_of(2), false, latest)
            .expect("expected a node to read the stored contract");
    assert!(!read_back.declares_the_same_as(&with_another_minimum, latest));
    assert!(!with_another_minimum.declares_the_same_as(&read_back, latest));
}

/// The integer properties of `properties`, by path, each with the type it is stored as: a
/// property, a member of an object at any depth, and the elements of a typed array.
fn integer_types(
    properties: &IndexMap<String, DocumentProperty>,
    prefix: &str,
    found: &mut Vec<(String, DocumentPropertyType)>,
) {
    for (name, property) in properties {
        let path = format!("{prefix}{name}");
        match &property.property_type {
            DocumentPropertyType::Object(members) => {
                integer_types(members, &format!("{path}."), found)
            }
            DocumentPropertyType::TypedArray(array) => {
                if array.item_type.integer_type_name().is_some() {
                    found.push((format!("{path}[]"), (*array.item_type).clone()));
                }
            }
            integer if integer.integer_type_name().is_some() => found.push((path, integer.clone())),
            _ => {}
        }
    }
}

/// Every contract registered on mainnet and testnet before protocol version 16 says `"type":
/// "integer"` and leaves the type to its bounds. The rewrite to typed definitions names each
/// type, and keeps none of these contracts as stored for it: each of their integer
/// properties is stored, in the contract read back from the definitions, as the type it was
/// stored as before, which the definition now names.
#[test]
fn should_rewrite_every_corpus_contract_naming_the_type_each_integer_is_stored_as() {
    let latest = PlatformVersion::latest();
    let lines = include_str!("../../../../tests/fixtures/contract_corpus/mainnet.jsonl")
        .lines()
        .map(|line| ("mainnet", line))
        .chain(
            include_str!("../../../../tests/fixtures/contract_corpus/testnet.jsonl")
                .lines()
                .map(|line| ("testnet", line)),
        );
    let (mut contracts, mut rewritten, mut integers, mut with_integers) = (0, 0, 0, 0);
    let mut kept_as_stored: BTreeMap<String, usize> = BTreeMap::new();
    for (network, line) in lines {
        let line: serde_json::Value = serde_json::from_str(line).expect("expected a corpus line");
        let id = line["id"].as_str().expect("expected a contract id");
        let stored = decode(
            line["data"].as_str().expect("expected contract bytes"),
            Encoding::Base64,
        )
        .expect("expected base64 contract bytes");
        contracts += 1;
        let bytes = match outcome_of(&stored) {
            StoredContractAsDefinitions::Rewritten(bytes) => bytes,
            StoredContractAsDefinitions::Kept(kept) => {
                let reason: String = kept.to_string().chars().take(60).collect();
                *kept_as_stored.entry(reason).or_default() += 1;
                continue;
            }
            StoredContractAsDefinitions::AlreadyDefinitions => {
                panic!("{network} {id}: the corpus holds no contract stored as definitions")
            }
        };
        rewritten += 1;
        let loaded = DataContract::versioned_deserialize_trusted(&stored, false, latest)
            .expect("expected a corpus contract to load");
        let read_back = DataContract::versioned_deserialize_trusted(&bytes, false, latest)
            .expect("expected the rewritten contract to load");
        assert!(read_back.is_held_as_definitions(), "{network} {id}");
        let mut before = Vec::new();
        let mut after = Vec::new();
        for (name, document_type) in loaded.document_types() {
            integer_types(document_type.properties(), &format!("{name}."), &mut before);
            integer_types(
                read_back.document_types()[name].properties(),
                &format!("{name}."),
                &mut after,
            );
        }
        assert_eq!(before, after, "{network} {id}");
        integers += before.len();
        if !before.is_empty() {
            with_integers += 1;
        }
    }
    eprintln!(
        "{contracts} contracts, {rewritten} rewritten ({with_integers} with {integers} integer \
         properties), kept as stored: {kept_as_stored:?}"
    );
    assert!(
        kept_as_stored.is_empty(),
        "kept as stored: {kept_as_stored:?}"
    );
    // The corpus as it is: every contract rewritten, 523 of them declaring an integer
    assert_eq!((contracts, rewritten), (749, 749));
    assert_eq!((with_integers, integers), (523, 2377));
}

/// A transient value is dropped before its document is stored, so a transient `integer`
/// property was never held to the range of the type its bounds give. Named, it would be:
/// the contract is kept as stored, and its documents are checked as before. The same
/// property, stored, is held to that range by its stored form already, and is named.
#[test]
fn should_keep_a_contract_whose_transient_integer_would_be_given_a_range() {
    let stored = |transient: bool| {
        let mut schema = platform_value!({
            "type": "object",
            "properties": {
                "label": { "type": "string", "maxLength": 20, "position": 0 },
                "nonce": { "type": "integer", "maximum": 10, "position": 1 },
            },
            "additionalProperties": false,
        });
        if transient {
            schema
                .set_value("transient", platform_value!(["nonce"]))
                .expect("expected the schema to take the keyword");
        }
        stored_with_schemas([("note".to_string(), schema)].into_iter().collect(), None)
    };

    assert_matches!(
        outcome_of(&stored(false)),
        StoredContractAsDefinitions::Rewritten(_)
    );
    let kept = kept(&stored(true));
    assert_matches!(
        &kept,
        ContractKeptAsStored::NamedTypesRefuseAcceptedDocuments(what) if what.contains("nonce"),
        "{kept}"
    );
}

/// A `contains` stores nothing: it matches elements. One that reads an integer definition of
/// the contract through a `$ref` matched any whole number within the definition's bounds,
/// a negative one under a `maximum` alone. Naming the definition would make it match only
/// what the named type holds, so the contract is kept as stored. A `contains` that reads
/// nothing the naming changes does not keep the contract from being rewritten.
#[test]
fn should_keep_a_contract_whose_contains_reads_a_definition_the_naming_changes() {
    let stored = |contains: Value| {
        let schema_defs: BTreeMap<String, Value> = [
            (
                "low".to_string(),
                platform_value!({ "type": "integer", "maximum": 10 }),
            ),
            (
                "word".to_string(),
                platform_value!({ "type": "string", "maxLength": 5 }),
            ),
        ]
        .into_iter()
        .collect();
        let schema = platform_value!({
            "type": "object",
            "properties": {
                "count": { "$ref": "#/$defs/low", "position": 0 },
                "levels": {
                    "type": "array",
                    "items": { "type": "integer" },
                    "maxItems": 4,
                    "contains": contains,
                    "position": 1,
                },
            },
            "additionalProperties": false,
        });
        stored_with_schemas(
            [("note".to_string(), schema)].into_iter().collect(),
            Some(schema_defs),
        )
    };

    let kept = kept(&stored(platform_value!({ "$ref": "#/$defs/low" })));
    assert_matches!(
        &kept,
        ContractKeptAsStored::NamedTypesRefuseAcceptedDocuments(what) if what.contains("contains"),
        "{kept}"
    );
    // A `contains` that says what it matches itself reads nothing the naming changes
    assert_matches!(
        outcome_of(&stored(
            platform_value!({ "type": "integer", "maximum": 10 })
        )),
        StoredContractAsDefinitions::Rewritten(_)
    );
}
