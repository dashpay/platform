use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::definition::v0::nested::Nested;
use crate::data_contract::document_type::definition::v0::property::Property;
use crate::data_contract::document_type::definition::v0::support::OrderedMap;
use crate::data_contract::document_type::definition::{DocumentTypeDefinition, SchemaDefinitions};
use crate::data_contract::document_type::serialized_version::DocumentTypeInSerializationFormat;
use crate::data_contract::document_type::ContractSchemaDefinitions;
use crate::data_contract::document_type::{ContestedPatterns, DocumentType};
use crate::serialization::PlatformSerializable;
use crate::validation::operations::ProtocolValidationOperation;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_value::{platform_value, Identifier, Value};
use std::collections::BTreeMap;

fn note_schema(payload: Value) -> Value {
    platform_value!({
        "type": "object",
        "properties": {
            "text": { "type": "string", "maxLength": 50, "position": 0 },
            "payload": payload,
        },
        "additionalProperties": false,
    })
}

fn from_schema(
    schema: &Value,
    platform_version: &PlatformVersion,
) -> Result<DocumentType, ProtocolError> {
    let config =
        DataContractConfig::default_for_version(platform_version).expect("expected a config");
    DocumentType::try_from_schema(
        Identifier::new([1; 32]),
        1,
        config.version(),
        "note",
        schema.clone(),
        None,
        &BTreeMap::new(),
        &config,
        true,
        &mut vec![],
        platform_version,
    )
}

fn from_definition(
    definition: &DocumentTypeDefinition,
    platform_version: &PlatformVersion,
) -> Result<DocumentType, ProtocolError> {
    let config =
        DataContractConfig::default_for_version(platform_version).expect("expected a config");
    DocumentType::try_from_definition(
        Identifier::new([1; 32]),
        1,
        config.version(),
        "note",
        definition,
        None,
        &BTreeMap::new(),
        &config,
        true,
        ContestedPatterns::CompiledOnBuild,
        &mut vec![],
        platform_version,
    )
}

fn compiled(document_type: &DocumentType) -> DocumentTypeInSerializationFormat {
    DocumentTypeInSerializationFormat::try_from_document_type(
        document_type.as_ref(),
        ContractSchemaDefinitions::None,
        PlatformVersion::latest(),
    )
    .expect("expected the document type to compile")
}

/// A document type is built from a definition from protocol version 16 on. At 15 the same
/// definition is not supported, while its schema registers as before.
#[test]
fn should_build_from_a_definition_from_protocol_version_16_only() {
    let latest = PlatformVersion::latest();
    let schema = note_schema(platform_value!({ "type": "integer", "position": 1 }));
    let definition = DocumentTypeDefinition::try_from_schema(&schema, latest).expect("reads");

    let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
    from_schema(&schema, version_15).expect("expected the schema to register at 15");
    let error = from_definition(&definition, version_15)
        .expect_err("expected no definition to build at 15");
    assert!(
        matches!(error, ProtocolError::NotSupported(_)),
        "expected a refusal as not supported, got {error}"
    );

    let version_16 = PlatformVersion::get(16).expect("expected protocol version 16");
    assert_eq!(
        compiled(&from_definition(&definition, version_16).expect("builds at 16")),
        compiled(&from_schema(&schema, version_16).expect("registers at 16")),
    );
    from_definition(&definition, latest).expect("expected the definition to build at the latest");
}

/// A definition is held to what registration holds the schema it writes back to, which holds
/// byte arrays written out: a `bytes` shorthand longer than a field may hold is refused where
/// it is read as a shorthand, and the byte array it stands for registers from a schema and
/// from a definition alike.
#[test]
fn should_hold_a_definition_to_the_rules_of_the_schema_it_writes_back() {
    let platform_version = PlatformVersion::latest();
    let too_long = u64::from(platform_version.system_limits.max_field_value_size) + 1;

    let shorthand =
        note_schema(platform_value!({ "type": "bytes", "size": too_long, "position": 1 }));
    from_schema(&shorthand, platform_version)
        .expect_err("expected registration to refuse the shorthand's size");

    let written_out = note_schema(platform_value!({
        "type": "array",
        "byteArray": true,
        "minItems": too_long,
        "maxItems": too_long,
        "position": 1,
    }));
    let registered = from_schema(&written_out, platform_version)
        .expect("expected the byte array written out to register");

    // The shorthand reads as the definition of the byte array written out
    let definition = DocumentTypeDefinition::try_from_schema(&shorthand, platform_version)
        .expect("expected the shorthand to read");
    assert_eq!(
        definition,
        DocumentTypeDefinition::try_from_schema(&written_out, platform_version).expect("reads")
    );
    assert_eq!(
        compiled(&from_definition(&definition, platform_version).expect("builds")),
        compiled(&registered),
    );
}

/// A definition whose schema nests deeper than a schema registers is refused as registration
/// refuses a contract: with a consensus error. No schema reads as such a definition, so it is
/// built in place: 127 objects one inside another write a schema 257 values deep, past the 256
/// a schema registers.
#[test]
fn should_refuse_a_definition_too_deep_to_write_as_registration_refuses_a_contract() {
    let refusal = std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            let platform_version = PlatformVersion::latest();
            let mut property: Property =
                serde_json::from_value(serde_json::json!({ "type": "string" }))
                    .expect("expected the leaf to read");
            for _ in 0..127 {
                let mut object: Property =
                    serde_json::from_value(serde_json::json!({ "type": "object" }))
                        .expect("expected the object to read");
                object.properties = Some(
                    OrderedMap::try_from_entries(vec![("a".to_string(), Nested(property))])
                        .expect("one name"),
                );
                property = object;
            }
            let schema = note_schema(platform_value!({ "type": "integer", "position": 1 }));
            let DocumentTypeDefinition::V0(mut definition) =
                DocumentTypeDefinition::try_from_schema(&schema, platform_version).expect("reads");
            definition.properties =
                OrderedMap::try_from_entries(vec![("a".to_string(), property)]).expect("one name");
            let definition = DocumentTypeDefinition::V0(definition);
            definition
                .to_schema(platform_version)
                .expect_err("expected the definition not to write as a schema");
            // Registration records the size of the definition it refuses, the bytes it
            // encodes to, as the depth check of a schema records the size it measured; a
            // parse that does not validate records none
            let config = DataContractConfig::default_for_version(platform_version)
                .expect("expected a config");
            let recorded = |full_validation: bool| {
                let mut operations = vec![];
                DocumentType::try_from_definition(
                    Identifier::new([1; 32]),
                    1,
                    config.version(),
                    "note",
                    &definition,
                    None,
                    &BTreeMap::new(),
                    &config,
                    full_validation,
                    ContestedPatterns::CompiledOnBuild,
                    &mut operations,
                    platform_version,
                )
                .expect_err("expected the definition to be refused");
                operations
            };
            let encoded = definition
                .serialize_to_bytes()
                .expect("expected the definition to encode")
                .len() as u64;
            assert_eq!(
                recorded(true),
                vec![ProtocolValidationOperation::DocumentTypeSchemaValidationForSize(encoded)]
            );
            assert!(recorded(false).is_empty());
            from_definition(&definition, platform_version)
                .expect_err("expected the definition to be refused")
        })
        .expect("expected a thread")
        .join()
        .expect("expected the thread to finish");
    assert!(
        matches!(refusal, ProtocolError::ConsensusError(_)),
        "expected a consensus error, got {refusal}"
    );
}

/// Registration bills a definition the size of what it was given: the bytes the definition
/// and the contract's definitions encode to, where it bills a schema the values it holds.
/// Every other operation it records is the one the schema records. A parse that does not
/// validate records no size.
#[test]
fn should_bill_a_definition_the_bytes_it_and_the_definitions_encode_to() {
    let platform_version = PlatformVersion::latest();
    let config =
        DataContractConfig::default_for_version(platform_version).expect("expected a config");
    let schema = note_schema(platform_value!({ "$ref": "#/$defs/label", "position": 1 }));
    let schema_defs: BTreeMap<String, Value> = BTreeMap::from([(
        "label".to_string(),
        platform_value!({ "type": "string", "maxLength": 5 }),
    )]);
    let definition = DocumentTypeDefinition::try_from_schema(&schema, platform_version)
        .expect("expected the schema to read as a definition");
    let definitions = SchemaDefinitions::try_from_schema_defs(&schema_defs, platform_version)
        .expect("expected the definitions to read");
    let sizes = |operations: &[ProtocolValidationOperation]| -> Vec<u64> {
        operations
            .iter()
            .filter_map(|operation| match operation {
                ProtocolValidationOperation::DocumentTypeSchemaValidationForSize(size) => {
                    Some(*size)
                }
                _ => None,
            })
            .collect()
    };
    let others = |operations: &[ProtocolValidationOperation]| -> Vec<ProtocolValidationOperation> {
        operations
            .iter()
            .filter(|operation| {
                !matches!(
                    operation,
                    ProtocolValidationOperation::DocumentTypeSchemaValidationForSize(_)
                )
            })
            .cloned()
            .collect()
    };
    let from_definition =
        |definitions: Option<&SchemaDefinitions>, schema: &Value, full_validation: bool| {
            let definition = DocumentTypeDefinition::try_from_schema(schema, platform_version)
                .expect("expected the schema to read as a definition");
            let mut operations = vec![];
            DocumentType::try_from_definition(
                Identifier::new([1; 32]),
                1,
                config.version(),
                "note",
                &definition,
                definitions,
                &BTreeMap::new(),
                &config,
                full_validation,
                ContestedPatterns::CompiledOnBuild,
                &mut operations,
                platform_version,
            )
            .expect("expected the definition to build");
            operations
        };

    let mut of_the_schema = vec![];
    DocumentType::try_from_schema(
        Identifier::new([1; 32]),
        1,
        config.version(),
        "note",
        schema.clone(),
        Some(&schema_defs),
        &BTreeMap::new(),
        &config,
        true,
        &mut of_the_schema,
        platform_version,
    )
    .expect("expected the schema to build");
    let of_the_definition = from_definition(Some(&definitions), &schema, true);

    let encoded =
        |bytes: Result<Vec<u8>, ProtocolError>| bytes.expect("expected to encode").len() as u64;
    let definition_bytes = encoded(definition.serialize_to_bytes());
    let definitions_bytes = encoded(definitions.serialize_to_bytes());
    assert_eq!(
        sizes(&of_the_definition),
        vec![definition_bytes + definitions_bytes]
    );
    assert_eq!(sizes(&of_the_schema).len(), 1);
    assert_ne!(sizes(&of_the_schema), sizes(&of_the_definition));
    assert!(!others(&of_the_schema).is_empty());
    assert_eq!(others(&of_the_schema), others(&of_the_definition));

    // Without definitions, the definition's bytes alone
    let plain = note_schema(platform_value!({ "type": "integer", "position": 1 }));
    let plain_bytes = encoded(
        DocumentTypeDefinition::try_from_schema(&plain, platform_version)
            .expect("expected the schema to read as a definition")
            .serialize_to_bytes(),
    );
    assert_eq!(
        sizes(&from_definition(None, &plain, true)),
        vec![plain_bytes]
    );

    // A contract read back from state bills nothing
    assert!(sizes(&from_definition(None, &plain, false)).is_empty());
}

/// A document type with a contested index whose one field match is `pattern`.
fn contested_schema(pattern: &str) -> Value {
    platform_value!({
        "type": "object",
        "properties": {
            "label": { "type": "string", "maxLength": 63, "position": 0 },
        },
        "required": ["label"],
        "indices": [{
            "name": "byLabel",
            "properties": [{ "label": "asc" }],
            "unique": true,
            "contested": {
                "fieldMatches": [{ "field": "label", "regexPattern": pattern }],
                "resolution": 0,
                "description": "a contested label",
            },
        }],
        "additionalProperties": false,
    })
}

/// Under the rules of registration a contested index's pattern is compiled as the index is
/// read, and one that does not compile refused, whatever the caller asks of the patterns: a
/// caller that asks for those rules gets the verdict a node gives. Leaving a pattern to its
/// first match is for a build without them alone, the one of stored bytes nothing has
/// authenticated.
#[test]
fn should_compile_contested_patterns_under_the_rules_of_registration_whatever_is_asked() {
    let platform_version = PlatformVersion::latest();
    let definition =
        DocumentTypeDefinition::try_from_schema(&contested_schema("("), platform_version)
            .expect("expected the schema to read as a definition");
    let config =
        DataContractConfig::default_for_version(platform_version).expect("expected a config");
    let built = |full_validation: bool, contested_patterns: ContestedPatterns| {
        DocumentType::try_from_definition(
            Identifier::new([1; 32]),
            1,
            config.version(),
            "label",
            &definition,
            None,
            &BTreeMap::new(),
            &config,
            full_validation,
            contested_patterns,
            &mut vec![],
            platform_version,
        )
    };

    let refusal = built(true, ContestedPatterns::CompiledOnBuild)
        .expect_err("expected registration to refuse the pattern")
        .to_string();
    assert!(refusal.contains("regex"), "{refusal}");
    assert_eq!(
        built(true, ContestedPatterns::CompiledOnFirstMatch)
            .expect_err("expected registration to refuse the pattern whatever is asked")
            .to_string(),
        refusal
    );

    // Without those rules the pattern is compiled, or left to its first match, as asked
    assert!(built(false, ContestedPatterns::CompiledOnBuild).is_err());
    assert!(built(false, ContestedPatterns::CompiledOnFirstMatch).is_ok());
}

/// A property drawn at random builds from a definition as from the schema the definition
/// writes back to, where `random_generated_from` admits the function: the range is read from
/// the definition's own bounds, under the same rules. Where no table admits it, the definition
/// is refused as the schema is.
#[test]
fn should_build_a_property_drawn_at_random_from_a_definition_as_from_its_schema() {
    use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
    use crate::data_contract::document_type::RandomRange;

    let mut drawing = PlatformVersion::latest().clone();
    drawing
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .random_generated_from = Some(0);
    let drawn = |bounds: Value| {
        let mut payload = platform_value!({
            "type": "integer",
            "generatedFrom": { "function": "sys.random.uniform", "params": [] },
            "position": 1,
        });
        for (key, value) in bounds.into_btree_string_map().expect("bounds are a map") {
            payload.insert(key, value).expect("payload is a map");
        }
        note_schema(payload)
    };

    let schema = drawn(platform_value!({ "minimum": -5, "maximum": 100 }));
    let definition = DocumentTypeDefinition::try_from_schema(&schema, &drawing).expect("reads");
    let built = from_definition(&definition, &drawing).expect("builds");
    assert_eq!(
        compiled(&built),
        compiled(&from_schema(&schema, &drawing).expect("registers")),
    );
    assert_eq!(
        built
            .as_ref()
            .flattened_properties()
            .get("payload")
            .and_then(|property| property.generated_from.as_ref())
            .and_then(|generated_from| generated_from.range),
        RandomRange::new(-5, 100)
    );

    // The rules the schema's range is held to hold the definition's
    for (bounds, needle) in [
        (
            platform_value!({ "maximum": 100 }),
            "must declare both a minimum and a maximum",
        ),
        (
            platform_value!({ "minimum": 9, "maximum": 1 }),
            "may not be above its maximum",
        ),
        (
            platform_value!({ "minimum": 1, "maximum": 100, "multipleOf": 2 }),
            "may not declare multipleOf",
        ),
    ] {
        let definition = DocumentTypeDefinition::try_from_schema(&drawn(bounds), &drawing)
            .expect("reads, as the definition does not apply registration's rules");
        let error = from_definition(&definition, &drawing).expect_err("expected a refusal");
        assert!(error.to_string().contains(needle), "{needle}: {error}");
    }

    // Where the table does not admit it (protocol version 16) the check of the definition
    // does not know the name, as the schema check does not
    let error = from_definition(
        &definition,
        PlatformVersion::get(16).expect("expected protocol version 16"),
    )
    .expect_err("expected protocol version 16 not to admit the function");
    assert!(
        error
            .to_string()
            .contains("names a function this protocol version does not admit"),
        "{error}"
    );
}
