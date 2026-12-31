#[path = "fixtures/contract_corpus/mod.rs"]
mod contract_corpus;

use contract_corpus::{contracts, CorpusContract, Network};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::accessors::v1::DataContractV1Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::definition::{DocumentTypeDefinition, SchemaDefinitions};
use dpp::data_contract::document_type::property_constraints::DocumentSystemValues;
use dpp::data_contract::document_type::schema::validation_schema::SchemaKeyword;
use dpp::data_contract::document_type::serialized_version::DocumentTypeInSerializationFormat;
use dpp::data_contract::document_type::{
    ContestedPatterns, ContractSchemaDefinitions, DocumentType,
};
use dpp::data_contract::schema::DataContractSchemaMethodsV0;
use dpp::data_contract::serialized_version::{
    DataContractInSerializationFormat, StoredContractAsDefinitions,
};
use dpp::data_contract::validate_document::DataContractDocumentValidationMethodsV0;
use dpp::data_contract::DataContract;
use dpp::platform_serialization::PLATFORM_BINCODE_CONFIG;
use dpp::platform_value::Value;
use dpp::serialization::{
    PlatformDeserializableUntrusted,
    PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted,
    PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted,
    PlatformSerializable, PlatformSerializableWithPlatformVersion,
};
use dpp::version::PlatformVersion;
use std::collections::{BTreeMap, BTreeSet};

/// Loads a stored contract the way Drive does: trusted bytes, no full validation.
fn load(contract: &CorpusContract, platform_version: &PlatformVersion) -> DataContract {
    DataContract::versioned_deserialize_trusted(&contract.bytes, false, platform_version)
        .unwrap_or_else(|error| {
            panic!(
                "{:?} contract {} failed to load at protocol version {}: {error}",
                contract.network, contract.id, platform_version.protocol_version
            )
        })
}

/// [`load`], with each integer property naming the type it is stored as, as a contract of
/// protocol version 16 declares it: the corpus holds contracts registered before, whose
/// schemas say `"type": "integer"` and leave the type to their bounds, which no typed
/// definition does.
fn load_naming_integer_types(
    contract: &CorpusContract,
    platform_version: &PlatformVersion,
) -> DataContract {
    load(contract, platform_version)
        .naming_integer_types(platform_version)
        .unwrap_or_else(|error| {
            panic!(
                "{:?} contract {} does not name its integer types: {error}",
                contract.network, contract.id
            )
        })
}

/// The format a corpus contract's bytes hold, its integer types named as
/// [`load_naming_integer_types`] names them.
fn format_naming_integer_types(
    contract: &CorpusContract,
    platform_version: &PlatformVersion,
) -> DataContractInSerializationFormat {
    let origin = format!("{:?} contract {}", contract.network, contract.id);
    let (format, _) = dpp::bincode::decode_from_slice::<DataContractInSerializationFormat, _>(
        &contract.bytes,
        PLATFORM_BINCODE_CONFIG,
    )
    .unwrap_or_else(|error| panic!("{origin} does not decode: {error}"));
    format
        .naming_integer_types(platform_version)
        .unwrap_or_else(|error| panic!("{origin} does not name its integer types: {error}"))
}

#[test]
fn should_hold_every_mainnet_contract_and_every_distinct_testnet_schema() {
    let corpus = contracts();
    let count = |network| corpus.iter().filter(|c| c.network == network).count();
    assert_eq!(count(Network::Mainnet), 55);
    assert_eq!(count(Network::Testnet), 694);
}

#[test]
fn should_load_every_corpus_contract_at_protocol_version_14() {
    let platform_version = PlatformVersion::get(14).expect("expected protocol version 14");
    let document_types: usize = contracts()
        .iter()
        .map(|contract| {
            let loaded = load(contract, platform_version);
            assert_eq!(
                loaded
                    .id()
                    .to_string(dpp::platform_value::string_encoding::Encoding::Base58),
                contract.id
            );
            assert_eq!(loaded.version(), contract.version);
            loaded.document_types().len()
        })
        .sum();
    assert_eq!(document_types, 106 + 1397);
}

#[test]
fn should_load_every_mainnet_corpus_contract_at_protocol_version_13() {
    // Mainnet ran protocol version 13 when the corpus was taken. A testnet contract written
    // at 14 may use what 13 refuses, so only mainnet's are loaded here
    let platform_version = PlatformVersion::get(13).expect("expected protocol version 13");
    let document_types: usize = contracts()
        .iter()
        .filter(|contract| contract.network == Network::Mainnet)
        .map(|contract| {
            let loaded = load(contract, platform_version);
            assert_eq!(loaded.version(), contract.version);
            loaded.document_types().len()
        })
        .sum();
    assert_eq!(document_types, 106);
}

#[test]
fn should_load_every_corpus_contract_at_the_latest_protocol_version() {
    let platform_version = PlatformVersion::latest();
    for contract in contracts() {
        let loaded = load(&contract, platform_version);
        assert_eq!(loaded.version(), contract.version);
    }
}

/// No contract registered on either network holds more patterns, or a larger one, than
/// consensus admits from protocol version 15, or than a mempool admits before it, where it
/// also keeps out a schema declaring `format: regex`.
#[test]
fn should_hold_every_corpus_contract_within_the_schema_pattern_bounds() {
    let latest = PlatformVersion::latest();
    let before_the_rule = PlatformVersion::get(14).expect("expected protocol version 14");
    for contract in contracts() {
        let loaded = load(&contract, latest);
        let document_schemas: BTreeMap<String, Value> = loaded
            .document_schemas()
            .into_iter()
            .map(|(name, schema)| (name, schema.clone()))
            .collect();
        for result in [
            DataContract::validate_schema_patterns(&document_schemas, loaded.schema_defs(), latest),
            DataContract::validate_schema_patterns_for_mempool(
                &document_schemas,
                loaded.schema_defs(),
                before_the_rule,
            ),
        ] {
            let result = result.expect("expected the pattern bound to run");
            assert!(
                result.is_valid(),
                "{:?} contract {} is over the pattern bound: {:?}",
                contract.network,
                contract.id,
                result.errors
            );
        }
    }
}

#[test]
fn should_reload_every_corpus_contract_reserialized_at_the_latest_protocol_version() {
    let platform_version = PlatformVersion::latest();
    for contract in contracts() {
        let loaded = load(&contract, platform_version);
        let bytes = loaded
            .serialize_to_bytes_with_platform_version(platform_version)
            .unwrap_or_else(|error| {
                panic!(
                    "{:?} contract {} failed to serialize: {error}",
                    contract.network, contract.id
                )
            });
        let reloaded = DataContract::versioned_deserialize_trusted(&bytes, false, platform_version)
            .unwrap_or_else(|error| {
                panic!(
                    "{:?} contract {} failed to reload: {error}",
                    contract.network, contract.id
                )
            });
        assert_eq!(
            reloaded, loaded,
            "{:?} contract {} changed through a serialization round trip",
            contract.network, contract.id
        );
    }
}

#[test]
fn should_read_back_every_corpus_contract_from_its_compiled_stored_form() {
    // From protocol version 16 a contract is stored in the form it is held in. A contract of
    // the corpus read from its schemas holds them, and is stored with them and its compiled
    // document types (format version 2), as protocol version 15 stores every contract. One
    // with no document type and no `$defs` holds no schema at all: it is held as definitions,
    // none, and stored as them (format version 3)
    let platform_version = PlatformVersion::latest();
    let mut document_types = 0;
    for contract in contracts() {
        let origin = format!("{:?} contract {}", contract.network, contract.id);
        let loaded = load(&contract, platform_version);
        let stored = loaded
            .serialize_to_storage_bytes(platform_version)
            .unwrap_or_else(|error| panic!("{origin} failed to compile: {error}"));
        let format = if loaded.is_held_as_definitions() {
            assert!(
                loaded.document_types().is_empty() && loaded.schema_defs().is_none(),
                "{origin} holds a schema and is held as definitions"
            );
            3
        } else {
            2
        };
        assert_eq!(
            stored[0], format,
            "{origin} is not stored in format version {format}"
        );

        // Fully validated, the stored form reads as its format version 1 does: its schemas
        // parsed and checked by today's rules, which a contract registered earlier may break
        let format_v1 = loaded
            .serialize_to_bytes_with_platform_version(platform_version)
            .expect("expected the contract to serialize");
        match (
            DataContract::versioned_deserialize_trusted(&stored, true, platform_version),
            DataContract::versioned_deserialize_trusted(&format_v1, true, platform_version),
        ) {
            (Ok(from_stored), Ok(from_format_v1)) => assert_eq!(
                from_stored, from_format_v1,
                "{origin} fully validated differs from its format version 1"
            ),
            (Err(from_stored), Err(from_format_v1)) => assert_eq!(
                from_stored.to_string(),
                from_format_v1.to_string(),
                "{origin} is refused otherwise than its format version 1"
            ),
            (from_stored, from_format_v1) => panic!(
                "{origin} fully validated: {from_stored:?}, its format version 1: {from_format_v1:?}"
            ),
        }

        // As Drive reads it; as a client reads it from a proof, which authenticates its
        // compiled types; and as the untrusted decoders read it, from its schemas
        let (stored_format, _) = dpp::bincode::decode_from_slice::<
            DataContractInSerializationFormat,
            _,
        >(&stored, PLATFORM_BINCODE_CONFIG)
        .unwrap_or_else(|error| panic!("{origin} stored form does not decode: {error}"));
        let read_backs = [
            DataContract::versioned_deserialize_trusted(&stored, false, platform_version),
            DataContract::try_from_platform_versioned(
                stored_format,
                false,
                &mut vec![],
                platform_version,
            ),
            DataContract::versioned_deserialize_untrusted(&stored, false, platform_version),
        ];
        let mut read_backs = read_backs.into_iter().map(|read_back| {
            read_back.unwrap_or_else(|error| panic!("{origin} failed to read back: {error}"))
        });
        let read_back = read_backs.next().expect("expected a read back");
        for other in read_backs {
            assert_eq!(other, read_back, "{origin} reads back differently");
        }
        assert_eq!(
            read_back, loaded,
            "{origin} changed through its stored form"
        );

        // What document type equality leaves out: an integer range's key type, and the
        // typed validation schema
        for (name, document_type) in loaded.document_types() {
            let read_back_type = read_back
                .document_type_for_name(name)
                .unwrap_or_else(|_| panic!("{origin} lost document type {name}"));
            for (index_name, index) in document_type.indexes() {
                let read_back_index = &read_back_type.indexes()[index_name];
                assert_eq!(
                    index.integer_range.as_ref().map(|range| range.key_type),
                    read_back_index
                        .integer_range
                        .as_ref()
                        .map(|range| range.key_type),
                    "{origin} {name} index {index_name} changed its integer range key type"
                );
            }
            assert_eq!(
                read_back
                    .document_type_validation_schema(name, platform_version)
                    .ok(),
                loaded
                    .document_type_validation_schema(name, platform_version)
                    .ok(),
                "{origin} {name} changed its validation schema"
            );
            document_types += 1;
        }

        // Stored again, the same bytes; in format version 1, the bytes the contract had
        assert_eq!(
            read_back
                .serialize_to_storage_bytes(platform_version)
                .expect("expected the contract to compile again"),
            stored,
            "{origin} compiles to other bytes the second time"
        );
        assert_eq!(
            read_back
                .serialize_to_bytes_with_platform_version(platform_version)
                .expect("expected the contract to serialize"),
            loaded
                .serialize_to_bytes_with_platform_version(platform_version)
                .expect("expected the contract to serialize"),
            "{origin} serializes to other format version 1 bytes after its stored form"
        );
    }
    assert_eq!(document_types, 106 + 1397);
}

/// A contract registered at the latest version keeps the native validator registration built of
/// each of its types, which its documents are checked with and its stored form holds the schema
/// of: it is the one the type's schema builds when nothing was kept, for every corpus contract
/// the latest version registers.
#[test]
fn should_keep_the_validation_schema_registration_builds_as_the_one_built_anew() {
    let platform_version = PlatformVersion::latest();
    let mut compared = 0;
    for contract in contracts() {
        // Registration fully validates; older contracts may fail the latest version's checks
        let Ok(registered) =
            DataContract::versioned_deserialize_trusted(&contract.bytes, true, platform_version)
        else {
            continue;
        };
        let read = load(&contract, platform_version);
        for name in registered.document_types().keys() {
            let kept = registered.document_type_validation_schema(name, platform_version);
            let built = read.document_type_validation_schema(name, platform_version);
            match (kept, built) {
                (Ok(kept), Ok(built)) => assert_eq!(
                    kept, built,
                    "{:?} contract {} document type {name}",
                    contract.network, contract.id
                ),
                (kept, built) => panic!(
                    "{:?} contract {} document type {name}: kept {kept:?}, built {built:?}",
                    contract.network, contract.id
                ),
            }
            compared += 1;
        }
    }
    assert!(
        compared > 0,
        "expected the latest version to register some corpus contract"
    );
}

/// The validation keywords of a schema the way the validation schema holds them: only the
/// keywords that constrain a value, at every node.
fn validation_keywords_of(schema: &Value) -> Value {
    let Value::Map(map) = schema else {
        return schema.clone();
    };
    Value::Map(
        map.iter()
            .filter_map(|(key, value)| {
                let keyword = key.as_text()?;
                if !SchemaKeyword::from_name(keyword).is_some_and(SchemaKeyword::constrains_a_value)
                {
                    return None;
                }
                let value = match (keyword, value) {
                    ("properties", Value::Map(properties)) => Value::Map(
                        properties
                            .iter()
                            .map(|(name, node)| (name.clone(), validation_keywords_of(node)))
                            .collect(),
                    ),
                    ("items" | "contains", node) => validation_keywords_of(node),
                    (_, value) => value.clone(),
                };
                Some((key.clone(), value))
            })
            .collect(),
    )
}

/// A schema as the JSON Schema validator reads it: converted to JSON, so a repeated key
/// keeps its last value, bytes are arrays of integers and every integer is 64-bit. Two such
/// schemas compare equal whatever their key order, as `preserve_order` maps compare by key.
fn validating_json(value: &Value) -> serde_json::Value {
    value
        .try_to_validating_json()
        .expect("expected a schema the validator reads")
}

fn resolve<'a>(root: &'a Value, reference: &str) -> &'a Value {
    reference
        .strip_prefix('#')
        .and_then(|pointer| root.pointer(pointer))
        .unwrap_or_else(|| panic!("expected {reference} to resolve"))
}

#[test]
fn should_build_a_validation_schema_holding_every_validation_keyword_of_every_corpus_document_type()
{
    let platform_version = PlatformVersion::latest();
    let mut built = 0;
    let mut with_references = 0;
    for contract in contracts() {
        let loaded = load(&contract, platform_version);
        for (name, document_type) in loaded.document_types() {
            let schema = loaded
                .document_type_validation_schema(name, platform_version)
                .unwrap_or_else(|error| {
                    panic!(
                        "{:?} contract {} document type {name}: {error}",
                        contract.network, contract.id
                    )
                });

            // What the document validator compiles today.
            let root = DocumentType::enrich_with_base_schema(
                document_type.schema().clone(),
                loaded.schema_defs().map(|defs| Value::from(defs.clone())),
                platform_version,
            )
            .expect("expected the base schema to apply");
            let root =
                DocumentType::expand_property_type_shorthands(&root, false, platform_version)
                    .expect("expected the shorthands to expand")
                    .unwrap_or(root);

            assert_eq!(
                validating_json(&schema.root.to_value()),
                validating_json(&validation_keywords_of(&root)),
                "{:?} contract {} document type {name}",
                contract.network,
                contract.id
            );
            for (reference, node) in &schema.references {
                assert_eq!(
                    validating_json(&node.to_value()),
                    validating_json(&validation_keywords_of(resolve(&root, reference))),
                    "{:?} contract {} document type {name} reference {reference}",
                    contract.network,
                    contract.id
                );
            }
            if !schema.references.is_empty() {
                with_references += 1;
            }
            built += 1;
        }
    }
    assert_eq!(built, 106 + 1397);
    assert!(
        with_references > 0,
        "expected some corpus document type to use a $ref"
    );
}

/// Every document type of the corpus, and every contract's `$defs`, reads as a typed definition
/// that says what its schema says: the definition writes back the schema it was read from,
/// keyword for keyword, the schema it writes parses to the same document type, compiled, and
/// the definition's bytes read back as the definition. Together the definitions take less than
/// half the bytes of their schemas.
#[test]
fn should_read_every_corpus_document_type_as_a_typed_definition_that_writes_its_schema_back() {
    let platform_version = PlatformVersion::latest();
    let mut document_types = 0;
    let (mut schema_bytes, mut definition_bytes) = (0usize, 0usize);
    let mut refusals: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for contract in contracts() {
        let origin = format!("{:?} contract {}", contract.network, contract.id);
        let loaded = load_naming_integer_types(&contract, platform_version);
        let mut format = format_naming_integer_types(&contract, platform_version);

        let mut written_schemas = BTreeMap::new();
        for (name, schema) in format.document_schemas() {
            document_types += 1;
            let definition = match DocumentTypeDefinition::try_from_schema(schema, platform_version)
            {
                Ok(definition) => definition,
                Err(error) => {
                    refusals
                        .entry(error.to_string())
                        .or_default()
                        .push(format!("{origin} {name}"));
                    continue;
                }
            };

            // The schema written back holds the keywords of the one read, shorthands expanded
            let written = definition
                .to_schema(platform_version)
                .unwrap_or_else(|error| panic!("{origin} {name} does not write: {error}"));
            let expanded =
                DocumentType::expand_property_type_shorthands(schema, false, platform_version)
                    .expect("expected the shorthands to expand");
            assert_eq!(
                validating_json(&written),
                validating_json(expanded.as_ref().unwrap_or(schema)),
                "{origin} {name} is written back as another schema"
            );

            // The bytes read back, and take less room than the schema's
            let bytes = definition
                .serialize_to_bytes()
                .unwrap_or_else(|error| panic!("{origin} {name} does not serialize: {error}"));
            assert_eq!(
                DocumentTypeDefinition::deserialize_from_bytes_untrusted_exact(&bytes)
                    .unwrap_or_else(|error| panic!("{origin} {name} does not read back: {error}")),
                definition,
                "{origin} {name} changed through its bytes"
            );
            definition_bytes += bytes.len();
            schema_bytes += dpp::bincode::encode_to_vec(schema, PLATFORM_BINCODE_CONFIG)
                .expect("expected the schema to encode")
                .len();
            written_schemas.insert(name.clone(), written);
        }

        let written_defs = match format.schema_defs() {
            None => None,
            Some(schema_defs) => {
                match SchemaDefinitions::try_from_schema_defs(schema_defs, platform_version) {
                    Ok(definitions) => {
                        let bytes = definitions.serialize_to_bytes().expect("serializes");
                        assert_eq!(
                            SchemaDefinitions::deserialize_from_bytes_untrusted_exact(&bytes)
                                .expect("deserializes"),
                            definitions,
                            "{origin} `$defs` changed through their bytes"
                        );
                        Some(
                            definitions
                                .to_schema_defs(platform_version)
                                .expect("writes"),
                        )
                    }
                    Err(error) => {
                        refusals
                            .entry(error.to_string())
                            .or_default()
                            .push(format!("{origin} $defs"));
                        continue;
                    }
                }
            }
        };
        if written_schemas.len() != format.document_schemas().len() {
            continue;
        }

        // The contract of the schemas written back parses to the same document types
        *format
            .document_schemas_mut()
            .expect("expected a carried format") = written_schemas;
        match &mut format {
            DataContractInSerializationFormat::V0(v0) => v0.schema_defs = written_defs,
            DataContractInSerializationFormat::V1(v1) => v1.schema_defs = written_defs,
            DataContractInSerializationFormat::V2(_) => panic!("{origin} is in the stored format"),
            DataContractInSerializationFormat::V3(_) => panic!("{origin} holds definitions"),
        }
        let rewritten =
            DataContract::try_from_platform_versioned(format, false, &mut vec![], platform_version)
                .unwrap_or_else(|error| panic!("{origin} written back does not parse: {error}"));
        for (name, document_type) in loaded.document_types() {
            let rewritten_type = rewritten
                .document_types()
                .get(name)
                .unwrap_or_else(|| panic!("{origin} written back lost document type {name}"));
            let compiled = |contract: &DataContract, document_type: &DocumentType| {
                DocumentTypeInSerializationFormat::try_from_document_type(
                    document_type.as_ref(),
                    contract.contract_definitions(),
                    platform_version,
                )
                .unwrap_or_else(|error| panic!("{origin} {name} does not compile: {error}"))
            };
            assert_eq!(
                compiled(&rewritten, rewritten_type),
                compiled(&loaded, document_type),
                "{origin} {name} written back is another document type"
            );
        }
    }
    assert_eq!(document_types, 106 + 1397);
    assert!(
        refusals.is_empty(),
        "{} kinds of refusal:\n{}",
        refusals.len(),
        refusals
            .iter()
            .map(|(error, types)| format!("{} x {error}\n    first: {}", types.len(), types[0]))
            .collect::<Vec<_>>()
            .join("\n")
    );
    assert!(
        definition_bytes * 2 < schema_bytes,
        "the definitions take {definition_bytes} bytes, their schemas {schema_bytes}"
    );
}

/// Every document type of the corpus is built from its typed definition to the document type
/// its schema builds: loaded as a contract holds it, and under the rules of registration at
/// the latest protocol version, where a schema that is refused is refused as a definition with
/// the same error.
#[test]
fn should_build_every_corpus_document_type_from_its_definition_as_from_its_schema() {
    let platform_version = PlatformVersion::latest();
    let (mut built, mut registered, mut refused) = (0, 0, 0);
    for contract in contracts() {
        let origin = format!("{:?} contract {}", contract.network, contract.id);
        let loaded = load_naming_integer_types(&contract, platform_version);
        let format = format_naming_integer_types(&contract, platform_version);
        let system_version = match &format {
            DataContractInSerializationFormat::V0(_) => 0,
            DataContractInSerializationFormat::V1(_) => 1,
            DataContractInSerializationFormat::V2(_) => panic!("{origin} is in the stored format"),
            DataContractInSerializationFormat::V3(_) => panic!("{origin} holds definitions"),
        };
        let definitions = format.schema_defs().map(|schema_defs| {
            SchemaDefinitions::try_from_schema_defs(schema_defs, platform_version)
                .unwrap_or_else(|error| panic!("{origin} `$defs` do not read: {error}"))
        });
        // The contract held as the definitions its schemas read as, built from its format
        // version 3 as a node builds the contract a transition carries. A type built from its
        // definition is compiled with the definitions this contract holds, and one built from
        // its schema with the `$defs` of the loaded contract, so neither is compiled from the
        // other's form
        let held_as_definitions = DataContract::try_from_platform_versioned(
            DataContractInSerializationFormat::try_from_data_contract_with_definitions(
                &loaded,
                platform_version,
            )
            .unwrap_or_else(|error| panic!("{origin} does not read as definitions: {error}")),
            false,
            &mut vec![],
            platform_version,
        )
        .unwrap_or_else(|error| panic!("{origin} does not build from its definitions: {error}"));
        assert!(held_as_definitions.is_held_as_definitions(), "{origin}");
        assert_eq!(
            held_as_definitions.definitions(),
            definitions.as_ref(),
            "{origin}"
        );

        for (name, schema) in format.document_schemas() {
            let definition = DocumentTypeDefinition::try_from_schema(schema, platform_version)
                .unwrap_or_else(|error| panic!("{origin} {name} does not read: {error}"));
            for full_validation in [false, true] {
                let from_schema = DocumentType::try_from_schema(
                    loaded.id(),
                    system_version,
                    loaded.config().version(),
                    name,
                    schema.clone(),
                    format.schema_defs(),
                    loaded.tokens(),
                    loaded.config(),
                    full_validation,
                    &mut vec![],
                    platform_version,
                );
                let from_definition = DocumentType::try_from_definition(
                    loaded.id(),
                    system_version,
                    loaded.config().version(),
                    name,
                    &definition,
                    definitions.as_ref(),
                    loaded.tokens(),
                    loaded.config(),
                    full_validation,
                    ContestedPatterns::CompiledOnBuild,
                    &mut vec![],
                    platform_version,
                );
                let compiled =
                    |document_type: &DocumentType,
                     contract_definitions: ContractSchemaDefinitions| {
                        DocumentTypeInSerializationFormat::try_from_document_type(
                            document_type.as_ref(),
                            contract_definitions,
                            platform_version,
                        )
                        .unwrap_or_else(|error| panic!("{origin} {name} does not compile: {error}"))
                    };
                match (from_schema, from_definition) {
                    (Ok(from_schema), Ok(from_definition)) => {
                        assert_eq!(
                            compiled(&from_definition, held_as_definitions.contract_definitions()),
                            compiled(&from_schema, loaded.contract_definitions()),
                            "{origin} {name} is another document type from its definition \
                             (full validation: {full_validation})"
                        );
                        if full_validation {
                            registered += 1;
                        } else {
                            built += 1;
                        }
                    }
                    (Err(from_schema), Err(from_definition)) => {
                        assert_eq!(
                            from_definition.to_string(),
                            from_schema.to_string(),
                            "{origin} {name} is refused otherwise from its definition \
                             (full validation: {full_validation})"
                        );
                        refused += 1;
                    }
                    (from_schema, from_definition) => {
                        panic!(
                        "{origin} {name} (full validation: {full_validation}): from its schema \
                         {:?}, from its definition {:?}",
                        from_schema.map(|_| "built").map_err(|error| error.to_string()),
                        from_definition.map(|_| "built").map_err(|error| error.to_string()),
                    )
                    }
                }
            }
        }
    }
    // Every type builds as a contract holds it; under the rules of registration today, some
    // register and some are refused, and each kind is seen
    assert_eq!(built, 106 + 1397);
    assert_eq!(registered + refused, 106 + 1397);
    assert!(
        registered > 0 && refused > 0,
        "{registered} register, {refused} are refused"
    );
}

/// The first block of protocol version 16 rewrites every corpus contract to its typed
/// definitions, from each form a node stores it in before that version: its schemas alone, as
/// it was stored through protocol version 14, and its schemas with its compiled document
/// types, as protocol version 15 stores it. Both give the same bytes, a node reads them back
/// as a contract held as definitions, and rewriting them again changes nothing. The one
/// contract that is not rewritten from one of its forms is named.
#[test]
fn should_rewrite_every_corpus_contract_stored_before_protocol_version_16_as_definitions() {
    let platform_version = PlatformVersion::latest();
    let compiled_version = PlatformVersion::get(15).expect("expected protocol version 15");
    let mut kept = Vec::new();
    let mut rewritten = 0;
    for contract in contracts() {
        let origin = format!("{:?} contract {}", contract.network, contract.id);
        let stored_compiled = load(&contract, compiled_version)
            .serialize_to_storage_bytes(compiled_version)
            .unwrap_or_else(|error| panic!("{origin} is not stored at 15: {error}"));
        assert_eq!(stored_compiled.first(), Some(&2), "{origin}");

        let mut bytes_written = Vec::new();
        for (form, stored) in [("schemas", &contract.bytes), ("compiled", &stored_compiled)] {
            match DataContract::stored_bytes_as_definitions(stored, platform_version)
                .expect("expected protocol version 16 to store definitions")
            {
                StoredContractAsDefinitions::Rewritten(bytes) => {
                    assert_eq!(bytes.first(), Some(&3), "{origin} from {form}");
                    let read_back = DataContract::versioned_deserialize_trusted(
                        &bytes,
                        false,
                        platform_version,
                    )
                    .unwrap_or_else(|error| panic!("{origin} from {form}: {error}"));
                    assert!(read_back.is_held_as_definitions(), "{origin} from {form}");
                    assert_eq!(
                        DataContract::stored_bytes_as_definitions(&bytes, platform_version)
                            .expect("expected protocol version 16 to store definitions"),
                        StoredContractAsDefinitions::AlreadyDefinitions,
                        "{origin} from {form}"
                    );
                    bytes_written.push(bytes);
                    rewritten += 1;
                }
                outcome => kept.push(format!("{origin} from {form}: {outcome:?}")),
            }
        }
        if let [from_schemas, from_compiled] = bytes_written.as_slice() {
            assert_eq!(from_schemas, from_compiled, "{origin}");
        }
    }
    // Every contract of the corpus is rewritten from both of its stored forms. One, mainnet
    // contract 41jfTtvL4jV5WW7CxLv2Ftn7zjkESL1mxmokQSKwG7bw, declares tokens alone and its
    // `$defs` are empty: as definitions it takes one byte more than its schemas do, which
    // the rewrite does not hold against it.
    assert_eq!(kept, Vec::<String>::new());
    assert_eq!(rewritten, 2 * (55 + 694));
}

/// Every corpus contract, held as the typed definitions its schemas read as, expands to far
/// less than `max_expanded_definitions_size`: protocol version 16 refuses no contract like the
/// ones registered on mainnet and testnet. The largest expands to less than a tenth of it.
#[test]
fn should_expand_every_corpus_contract_to_far_less_than_the_cap() {
    use dpp::data_contract::document_type::definition::expanded_definitions_size;

    let platform_version = PlatformVersion::latest();
    let max_expanded_size = platform_version
        .system_limits
        .max_expanded_definitions_size
        .expect("expected the latest version to cap expanded definitions");
    let mut largest = (0, String::new());
    let mut measured = 0;
    for contract in contracts() {
        let origin = format!("{:?} contract {}", contract.network, contract.id);
        let loaded = load_naming_integer_types(&contract, platform_version);
        let DataContractInSerializationFormat::V3(v3) =
            DataContractInSerializationFormat::try_from_data_contract_with_definitions(
                &loaded,
                platform_version,
            )
            .unwrap_or_else(|error| panic!("{origin} does not read as definitions: {error}"))
        else {
            panic!("{origin} is not held as definitions");
        };
        let expanded =
            expanded_definitions_size(&v3.document_definitions, v3.definitions.as_ref(), None)
                .unwrap_or_else(|error| panic!("{origin} does not measure: {error}"));
        measured += 1;
        if expanded > largest.0 {
            largest = (expanded, origin);
        }
    }
    assert_eq!(measured, 749);
    assert!(
        largest.0 * 10 < u64::from(max_expanded_size),
        "{} expands to {} bytes, against a cap of {max_expanded_size}",
        largest.1,
        largest.0
    );
}

/// No document type registered on mainnet or testnet names nearly as many other contracts in its
/// references as `max_referenced_contracts_per_document`, so an update of any of them still
/// registers at protocol version 16.
#[test]
fn should_name_fewer_other_contracts_than_the_limit_in_every_corpus_document_type() {
    let platform_version = PlatformVersion::latest();
    let limit = usize::from(
        platform_version
            .system_limits
            .max_referenced_contracts_per_document
            .expect("expected the latest version to limit the contracts a type names"),
    );
    let mut most = 0;
    for contract in contracts() {
        let loaded = load(&contract, platform_version);
        for (name, document_type) in loaded.document_types() {
            let named: BTreeSet<_> = document_type
                .as_ref()
                .reference_declarations()
                .filter_map(|(_, reference)| reference.target())
                .flat_map(|target| target.leaves())
                .filter_map(|leaf| leaf.as_any_document_reference()?.contract_id)
                .filter(|contract_id| *contract_id != loaded.id())
                .collect();
            assert!(
                named.len() <= limit,
                "{:?} contract {} type {name} names {} other contracts",
                contract.network,
                contract.id,
                named.len()
            );
            most = most.max(named.len());
        }
    }
    assert_eq!(most, 2);
}

/// A value of `property` no smaller, in the bytes of its texts, than any the type admits:
/// each text takes the most bytes its characters could, held to the most bytes a value of a
/// document may take. A bound for sizing, not a document the type need admit: the type may
/// allow fewer characters than that, or only ASCII ones.
fn longest_value(
    property: &dpp::data_contract::document_type::DocumentPropertyType,
    most_bytes: usize,
) -> Option<Value> {
    use dpp::data_contract::document_type::DocumentPropertyType;
    let text = |characters: Option<usize>, bytes: Option<usize>| {
        let by_characters = characters.map_or(most_bytes, |count| count.saturating_mul(4));
        Value::Text(
            "a".repeat(
                by_characters
                    .min(bytes.unwrap_or(most_bytes))
                    .min(most_bytes),
            ),
        )
    };
    match property {
        DocumentPropertyType::String(sizes) => Some(text(
            sizes.max_length.map(usize::from),
            sizes.max_bytes.map(usize::from),
        )),
        DocumentPropertyType::Object(members) => Some(Value::Map(
            members
                .iter()
                .filter_map(|(name, member)| {
                    let value = longest_value(&member.property_type, most_bytes)?;
                    Some((Value::Text(name.clone()), value))
                })
                .collect(),
        )),
        DocumentPropertyType::TypedArray(array) => {
            let element = longest_value(&array.item_type, most_bytes)?;
            Some(Value::Array(vec![element; usize::from(array.max_items)]))
        }
        _ => None,
    }
}

/// No document of a type registered on either network can be charged more than a tenth of
/// what one transition may be for matching its texts against patterns, so the limit refuses
/// none of them. Counted on an upper bound of each type's documents ([`longest_value`]),
/// the dearest of which comes to 3,905,600 credits.
#[test]
fn should_charge_no_document_of_a_corpus_type_near_the_pattern_match_limit() {
    let platform_version = PlatformVersion::latest();
    let limits = &platform_version.system_limits;
    let most_bytes = limits.max_field_value_size as usize;
    let limit = limits
        .max_state_transition_pattern_match_fee
        .expect("expected the latest protocol version to limit the charge");
    let mut charged = 0;
    let mut most_charged = 0;
    for contract in contracts() {
        let loaded = load(&contract, platform_version);
        for (name, document_type) in loaded.document_types() {
            let properties: BTreeMap<String, Value> = document_type
                .properties()
                .iter()
                .filter_map(|(name, property)| {
                    Some((
                        name.clone(),
                        longest_value(&property.property_type, most_bytes)?,
                    ))
                })
                .collect();
            let fee = loaded
                .document_pattern_match_fee(name, &properties, true, u64::MAX, platform_version)
                .expect("expected the charge to be counted");
            assert!(
                fee <= limit / 10,
                "{:?} contract {} charges a {name} {fee} credits, more than a tenth of the \
                 {limit} one batch may be charged",
                contract.network,
                contract.id
            );
            charged += usize::from(fee > 0);
            most_charged = most_charged.max(fee);
        }
    }
    assert_eq!(most_charged, 3_905_600);
    // Types with patterns were measured, DPNS among them
    assert!(charged > 100, "{charged} document types were charged");
}

/// What the longest name the mainnet DPNS contract admits is charged for matching: a
/// document that contract's own validation passes.
#[test]
fn should_charge_the_longest_dpns_name_for_matching_its_texts() {
    let platform_version = PlatformVersion::latest();
    let contract = contracts()
        .into_iter()
        .find(|contract| {
            contract.network == Network::Mainnet
                && contract.id == "GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec"
        })
        .expect("expected the DPNS contract on mainnet");
    let dpns = load(&contract, platform_version);
    let name = "a".repeat(63);
    let properties = BTreeMap::from([
        ("label".to_string(), Value::Text(name.clone())),
        ("normalizedLabel".to_string(), Value::Text(name)),
        (
            "parentDomainName".to_string(),
            Value::Text("dash".to_string()),
        ),
        (
            "normalizedParentDomainName".to_string(),
            Value::Text("dash".to_string()),
        ),
        ("preorderSalt".to_string(), Value::Bytes32([1; 32])),
        (
            "records".to_string(),
            Value::Map(vec![(
                Value::Text("identity".to_string()),
                Value::Identifier([2; 32]),
            )]),
        ),
        (
            "subdomainRules".to_string(),
            Value::Map(vec![(
                Value::Text("allowSubdomains".to_string()),
                Value::Bool(false),
            )]),
        ),
    ]);
    let result = dpns
        .validate_document_properties(
            "domain",
            Value::from(properties.clone()),
            &DocumentSystemValues::default(),
            platform_version,
        )
        .expect("expected document validation to run");
    assert!(result.is_valid(), "{:?}", result.errors);
    let fee = dpns
        .document_pattern_match_fee("domain", &properties, true, u64::MAX, platform_version)
        .expect("expected the charge to be counted");
    assert_eq!(fee, 179_944);
}
