use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::accessors::{
    DocumentTypeV0Getters, DocumentTypeV2Getters,
};
use crate::data_contract::document_type::definition::v0::nested::Nested;
use crate::data_contract::document_type::definition::v0::property::Property;
use crate::data_contract::document_type::definition::v0::support::OrderedMap;
use crate::data_contract::document_type::definition::{DocumentTypeDefinition, SchemaDefinitions};
use crate::data_contract::document_type::restricted_creation::CreationRestrictionMode;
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
/// definition is not supported, while its schema registers as before: one that leaves the
/// type of an integer property to its bounds, where a definition names it.
#[test]
fn should_build_from_a_definition_from_protocol_version_16_only() {
    let latest = PlatformVersion::latest();
    let schema = note_schema(platform_value!({ "type": "i64", "position": 1 }));
    let definition = DocumentTypeDefinition::try_from_schema(&schema, latest).expect("reads");

    let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
    let schema_of_15 = note_schema(platform_value!({ "type": "integer", "position": 1 }));
    from_schema(&schema_of_15, version_15).expect("expected the schema to register at 15");
    from_schema(&schema, version_15)
        .expect_err("expected a schema naming an integer type to be refused at 15");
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
            let schema = note_schema(platform_value!({ "type": "i64", "position": 1 }));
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

/// Each generation of `try_from_definition` builds through one generation of the schema parser,
/// a constant of it: 0 through generation 4, 1 through generation 5, which reads `permissions`.
/// The tables pair the two slots so that a definition builds the type its schema builds: every
/// version and mock selecting a definition build selects the schema parser it builds through,
/// protocol version 16 selecting 1.
#[test]
fn should_pair_each_definition_build_with_the_schema_generation_it_builds_through() {
    use platform_version::version::PLATFORM_VERSIONS;
    let mut selected = BTreeMap::new();
    for platform_version in PLATFORM_VERSIONS.iter().chain(test_versions().iter()) {
        let class_methods = &platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .class_method_versions;
        let Some(definition) = class_methods.try_from_definition else {
            continue;
        };
        let schema_generation = match definition {
            0 => 4,
            1 => 5,
            unknown => panic!(
                "protocol version {} selects definition build {unknown}, which this build does \
                 not know",
                platform_version.protocol_version
            ),
        };
        assert_eq!(
            class_methods.try_from_schema, schema_generation,
            "protocol version {} builds definitions through generation {definition}, beside \
             schema generation {}",
            platform_version.protocol_version, class_methods.try_from_schema
        );
        selected.insert(platform_version.protocol_version, definition);
    }
    assert_eq!(selected.get(&16), Some(&1));
    assert!(PlatformVersion::latest()
        .dpp
        .contract_versions
        .document_type_versions
        .class_method_versions
        .try_from_definition
        .is_some());
}

/// The mock versions the tests of other crates run, beside the protocol versions.
fn test_versions() -> Vec<PlatformVersion> {
    use platform_version::version::mocks::v2_test::TEST_PLATFORM_V2;
    use platform_version::version::mocks::v3_test::TEST_PLATFORM_V3;
    use platform_version::version::mocks::v4_test::TEST_PLATFORM_V4;
    vec![TEST_PLATFORM_V2, TEST_PLATFORM_V3, TEST_PLATFORM_V4]
}

/// Generation 0 of `try_from_definition` reads no `permissions`, whatever schema parser a
/// table pairs it with: a definition declaring them is refused on every read, even where the
/// schema parser of the table would read them, and builds through generation 4 only.
#[test]
fn should_refuse_permissions_in_definition_build_0_whatever_the_schema_parser_selected() {
    let mut paired_with_5 = PlatformVersion::latest().clone();
    paired_with_5
        .dpp
        .contract_versions
        .document_type_versions
        .class_method_versions
        .try_from_definition = Some(0);
    let mut schema = note_schema(platform_value!({ "type": "i64", "position": 1 }));
    schema
        .set_value(
            "permissions",
            platform_value!({
                "ownerDeletes": { "roles": "$owner", "actions": ["delete"] }
            }),
        )
        .expect("sets");
    let definition =
        DocumentTypeDefinition::try_from_schema(&schema, &paired_with_5).expect("the schema reads");
    for full_validation in [true, false] {
        let config =
            DataContractConfig::default_for_version(&paired_with_5).expect("expected a config");
        let error = DocumentType::try_from_definition(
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
            &mut vec![],
            &paired_with_5,
        )
        .expect_err("expected definition build 0 to refuse `permissions`");
        assert!(
            error.to_string().contains("declares permissions"),
            "full validation {full_validation}: {error}"
        );
    }
}

/// Every document type of the worked examples of document permissions builds from its
/// definition as from its schema at the latest protocol version, under the
/// rules of registration and as a contract already holds it alike: its rules and the roles they
/// name included, so a definition declaring `permissions` never builds a type that drops them.
/// A rule registration refuses is refused from the definition too.
#[test]
fn should_build_every_permission_example_from_its_definition_as_from_its_schema() {
    use crate::data_contract::accessors::v0::DataContractV0Getters;
    use crate::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
    use crate::data_contract::document_type::permissions::DocumentTypePermissionsGetters;
    use crate::data_contract::DataContract;
    use crate::tests::fixtures::document_permissions::worked_examples;

    let platform_version = PlatformVersion::latest();
    let both_ways =
        |contract: &DataContract, name: &str, schema: &serde_json::Value, full_validation: bool| {
            let schema = Value::from(schema.clone());
            let definition = DocumentTypeDefinition::try_from_schema(&schema, platform_version)
                .unwrap_or_else(|error| panic!("{name}: expected the schema to read: {error}"));
            let build = |from_definition: bool| {
                let mut operations = vec![];
                if from_definition {
                    DocumentType::try_from_definition(
                        contract.id(),
                        1,
                        contract.config().version(),
                        name,
                        &definition,
                        None,
                        &BTreeMap::new(),
                        contract.config(),
                        full_validation,
                        ContestedPatterns::CompiledOnBuild,
                        &mut operations,
                        platform_version,
                    )
                } else {
                    DocumentType::try_from_schema(
                        contract.id(),
                        1,
                        contract.config().version(),
                        name,
                        schema.clone(),
                        None,
                        &BTreeMap::new(),
                        contract.config(),
                        full_validation,
                        &mut operations,
                        platform_version,
                    )
                }
            };
            (build(false), build(true))
        };
    let compiled = |document_type: &DocumentType| {
        DocumentTypeInSerializationFormat::try_from_document_type(
            document_type.as_ref(),
            ContractSchemaDefinitions::None,
            platform_version,
        )
        .expect("expected the document type to compile")
    };

    let mut with_permissions = 0;
    for (example, contract_json) in worked_examples() {
        let value = platform_value::to_value(&contract_json).expect("converts");
        let contract = DataContract::from_value(value, true, platform_version)
            .unwrap_or_else(|error| panic!("{example}: expected it to register: {error}"));
        let schemas = contract_json["documentSchemas"]
            .as_object()
            .expect("document schemas");
        for (name, schema) in schemas {
            for full_validation in [true, false] {
                let (from_schema, from_definition) =
                    both_ways(&contract, name, schema, full_validation);
                let at = format!("{example}.{name} (full validation: {full_validation})");
                let from_schema =
                    from_schema.unwrap_or_else(|error| panic!("{at}: from its schema: {error}"));
                let from_definition = from_definition
                    .unwrap_or_else(|error| panic!("{at}: from its definition: {error}"));
                assert_eq!(
                    from_definition.permissions(),
                    from_schema.permissions(),
                    "{at}"
                );
                assert_eq!(compiled(&from_definition), compiled(&from_schema), "{at}");
                with_permissions += usize::from(from_schema.permissions().is_some());
            }
        }

        // A create rule granting the owner, which registration refuses, is refused both ways
        if example == "grants" {
            let mut schema = schemas["award"].clone();
            schema["permissions"]["ownerCreates"] =
                serde_json::json!({ "roles": "$owner", "actions": ["create"], "fields": ["*"] });
            let (from_schema, from_definition) = both_ways(&contract, "award", &schema, true);
            from_schema.expect_err("expected the schema to be refused");
            from_definition.expect_err("expected the definition to be refused");

            // So is `creationRestrictionMode` beside permissions, which a definition holds as
            // a typed keyword and a schema as a key: the create rules answer who creates
            let mut schema = schemas["award"].clone();
            schema["creationRestrictionMode"] = serde_json::json!(0);
            let (from_schema, from_definition) = both_ways(&contract, "award", &schema, true);
            let refusals = [
                from_schema.expect_err("expected the schema to be refused"),
                from_definition.expect_err("expected the definition to be refused"),
            ];
            for refusal in refusals {
                assert!(
                    refusal.to_string().contains("creationRestrictionMode"),
                    "{refusal}"
                );
            }
        }
    }
    assert!(with_permissions > 20, "{with_permissions}");
}

/// Parser generation 4, which tables without document permissions register schemas with, reads no
/// `permissions`. A definition declaring them is refused there on every read, validating or not, as
/// registration refuses the schema it writes back: it never builds a document type without the
/// rules it holds. Under the rules of registration both entry points refuse, each billing the size
/// of what it was given first, as the depth check bills a schema before the schema check refuses
/// the keyword; a read of a contract already held bills nothing.
#[test]
fn should_refuse_the_permissions_of_a_definition_where_the_parser_reads_none() {
    use crate::tests::fixtures::document_permissions::without_document_permissions;
    let parser_4 = &without_document_permissions(PlatformVersion::latest());
    assert_eq!(
        parser_4
            .dpp
            .contract_versions
            .document_type_versions
            .class_method_versions
            .try_from_schema,
        4
    );
    let mut schema = note_schema(platform_value!({ "type": "i64", "position": 1 }));
    schema
        .set_value(
            "permissions",
            platform_value!({
                "ownerDeletes": { "roles": "$owner", "actions": ["delete"] }
            }),
        )
        .expect("sets");
    let definition =
        DocumentTypeDefinition::try_from_schema(&schema, parser_4).expect("the schema reads");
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
    let config = DataContractConfig::default_for_version(parser_4).expect("expected a config");
    let mut of_the_schema = vec![];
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
        &mut of_the_schema,
        parser_4,
    )
    .expect_err("registration refuses the keyword");
    assert_eq!(sizes(&of_the_schema).len(), 1);
    let definition_bytes = definition
        .serialize_to_bytes()
        .expect("expected the definition to encode")
        .len() as u64;
    for full_validation in [true, false] {
        let mut operations = vec![];
        let built = DocumentType::try_from_definition(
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
            parser_4,
        );
        let error = built.expect_err(&format!(
            "expected the definition to be refused (full validation: {full_validation})"
        ));
        assert!(
            matches!(error, ProtocolError::ConsensusError(_)),
            "full validation {full_validation}: {error}"
        );
        let billed = if full_validation {
            vec![definition_bytes]
        } else {
            vec![]
        };
        assert_eq!(
            sizes(&operations),
            billed,
            "full validation {full_validation}"
        );
    }
}

/// References reading `$actorId` (`apply_property_reference` 2, at the latest protocol version)
/// build from a definition as from its schema, validating or not: a
/// where equality and a notEqual and contains bound, inside an `anyOf` and a nested `allOf`, and
/// on the elements of a typed array. The DPNS-like worked example holds a findBy source and a
/// validWhen param reading the actor, built both ways by
/// `should_build_every_permission_example_from_its_definition_as_from_its_schema`. An actor read
/// the reference grammar refuses is refused both ways.
#[test]
fn should_build_references_reading_the_actor_from_a_definition_as_from_a_schema() {
    use crate::data_contract::document_type::permissions::ACTOR_ID;
    use serde_json::json;

    let platform_version = PlatformVersion::latest();
    let config = DataContractConfig::default_for_version(platform_version).expect("a config");
    let identifier = |position: u32| json!({ "type": "identifier", "position": position });
    let member = |where_value: serde_json::Value| json!({ "type": "permanentDocument", "documentType": "member", "where": where_value });
    let schemas = json!({
        "member": {
            "type": "object",
            "canBeDeleted": false,
            "documentsMutable": false,
            "indices": [{ "name": "byIdentity", "properties": [{ "identityId": "asc" }], "unique": true }],
            "properties": {
                "identityId": identifier(0),
                "invitedBy": identifier(1),
                "delegates": {
                    "type": "array",
                    "items": { "type": "identifier" },
                    "maxItems": 4,
                    "position": 2
                }
            },
            "required": ["identityId", "invitedBy"],
            "additionalProperties": false
        },
        "post": {
            "type": "object",
            "documentsMutable": false,
            "properties": {
                "memberId": {
                    "type": "identifier",
                    "position": 0,
                    "refersTo": {
                        "anyOf": [
                            member(json!({ "identityId": "$ownerId" })),
                            {
                                "allOf": [
                                    member(json!({ "invitedBy": ACTOR_ID })),
                                    member(json!({ "delegates": { "contains": ACTOR_ID } }))
                                ]
                            }
                        ]
                    }
                },
                "sponsorIds": {
                    "type": "array",
                    "items": {
                        "type": "identifier",
                        "refersTo": member(json!({ "invitedBy": { "notEqual": ACTOR_ID } }))
                    },
                    "maxItems": 4,
                    "position": 1
                }
            },
            "required": ["memberId"],
            "additionalProperties": false
        }
    });
    let contract_id = Identifier::new([7; 32]);
    let both_ways = |name: &str, schema: &serde_json::Value, full_validation: bool| {
        let schema = Value::from(schema.clone());
        let definition = DocumentTypeDefinition::try_from_schema(&schema, platform_version)
            .unwrap_or_else(|error| panic!("{name}: expected the schema to read: {error}"));
        let from_schema = DocumentType::try_from_schema(
            contract_id,
            1,
            config.version(),
            name,
            schema,
            None,
            &BTreeMap::new(),
            &config,
            full_validation,
            &mut vec![],
            platform_version,
        );
        let from_definition = DocumentType::try_from_definition(
            contract_id,
            1,
            config.version(),
            name,
            &definition,
            None,
            &BTreeMap::new(),
            &config,
            full_validation,
            ContestedPatterns::CompiledOnBuild,
            &mut vec![],
            platform_version,
        );
        (from_schema, from_definition)
    };
    let compiled = |document_type: &DocumentType| {
        DocumentTypeInSerializationFormat::try_from_document_type(
            document_type.as_ref(),
            ContractSchemaDefinitions::None,
            platform_version,
        )
        .expect("expected the document type to compile")
    };
    for full_validation in [true, false] {
        for (name, schema) in schemas.as_object().expect("schemas") {
            let (from_schema, from_definition) = both_ways(name, schema, full_validation);
            let at = format!("{name} (full validation: {full_validation})");
            let from_schema =
                from_schema.unwrap_or_else(|error| panic!("{at}: from its schema: {error}"));
            let from_definition = from_definition
                .unwrap_or_else(|error| panic!("{at}: from its definition: {error}"));
            assert_eq!(compiled(&from_definition), compiled(&from_schema), "{at}");
        }
        // Two equalities naming the actor are refused both ways
        let mut twice = schemas["post"].clone();
        twice["properties"]["memberId"]["refersTo"] =
            member(json!({ "identityId": ACTOR_ID, "invitedBy": ACTOR_ID }));
        let (from_schema, from_definition) = both_ways("post", &twice, full_validation);
        from_schema.expect_err("expected the schema to be refused");
        from_definition.expect_err("expected the definition to be refused");
    }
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
    let plain = note_schema(platform_value!({ "type": "i64", "position": 1 }));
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

/// A private type of `entrySize` 704 whose `private` declaration also holds `buckets`, when
/// given.
fn private_note_schema(buckets: Option<u64>) -> Value {
    let declaration = match buckets {
        Some(buckets) => platform_value!({ "entrySize": 704, "buckets": buckets }),
        None => platform_value!({ "entrySize": 704 }),
    };
    platform_value!({
        "type": "object",
        "private": declaration,
        "documentsMutable": false,
        "canBeDeleted": false,
        "properties": { "text": { "type": "string", "maxLength": 50, "position": 0 } },
        "additionalProperties": false,
    })
}

fn private_buckets_of(document_type: &DocumentType) -> u16 {
    document_type
        .as_ref()
        .private_document()
        .expect("expected a private type")
        .buckets()
}

/// A private type's definition may spread its entries over buckets, from 1 to the 256 of
/// `max_private_document_buckets`; one that declares none has one, bucket 0.
#[test]
fn should_build_a_private_type_of_the_buckets_its_definition_declares() {
    let latest = PlatformVersion::latest();
    assert_eq!(latest.system_limits.max_private_document_buckets, Some(256));
    for (buckets, expected) in [(None, 1), (Some(1), 1), (Some(16), 16), (Some(256), 256)] {
        let definition =
            DocumentTypeDefinition::try_from_schema(&private_note_schema(buckets), latest)
                .expect("reads");
        let document_type = from_definition(&definition, latest)
            .unwrap_or_else(|error| panic!("{buckets:?} buckets: {error}"));
        assert_eq!(private_buckets_of(&document_type), expected, "{buckets:?}");
    }
}

/// A definition declaring no bucket, or more than `max_private_document_buckets`, is refused
/// with the contract structure error registration gives.
#[test]
fn should_refuse_a_private_type_of_no_buckets_or_more_than_the_limit() {
    let latest = PlatformVersion::latest();
    for (buckets, expected) in [(0, "optionally `buckets`"), (257, "above the most buckets")] {
        let definition =
            DocumentTypeDefinition::try_from_schema(&private_note_schema(Some(buckets)), latest)
                .expect("reads");
        let error = from_definition(&definition, latest)
            .expect_err("expected the declaration to be refused");
        assert!(
            error.to_string().contains(expected),
            "{buckets} buckets: {error}"
        );
    }
}

/// A system contract starts as a schema. Its private stores must survive the same
/// round trip through a typed definition as those of a user contract.
#[test]
fn should_read_private_buckets_from_a_schema_as_from_its_definition() {
    let latest = PlatformVersion::latest();
    for count in [None, Some(1), Some(16), Some(256)] {
        let schema = private_note_schema(count);
        let parsed = from_schema(&schema, latest).expect("valid schema");
        let definition =
            DocumentTypeDefinition::try_from_schema(&schema, latest).expect("definition");
        let typed = from_definition(&definition, latest).expect("valid definition");
        assert_eq!(private_buckets_of(&parsed), private_buckets_of(&typed));
    }
    for count in [0, 257, 65537] {
        from_schema(&private_note_schema(Some(count)), latest).expect_err("invalid bucket count");
    }
}

/// Buckets exist from protocol version 16: a protocol version 15 schema declaring them is
/// refused, as one declaring any other key beside `entrySize` is, and one without them
/// registers as before.
#[test]
fn should_refuse_buckets_in_a_protocol_version_15_schema() {
    let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
    from_schema(&private_note_schema(None), version_15)
        .expect("expected a private type without buckets to register at 15");
    from_schema(&private_note_schema(Some(16)), version_15)
        .expect_err("expected buckets to be refused at 15");
}

/// [`private_note_schema`] with one bucket, declaring `creationRestrictionMode` as `mode`.
fn private_note_schema_with_creation_mode(mode: u64) -> Value {
    let mut schema = private_note_schema(None);
    if let Value::Map(schema_map) = &mut schema {
        schema_map.push((
            Value::Text("creationRestrictionMode".to_string()),
            Value::U64(mode),
        ));
    }
    schema
}

/// A private type's definition may say whether the type takes new entries, as its schema may
/// (protocol version 16): 0, anyone appends, or 2, nobody does, and the type built from the
/// definition holds the mode the one parsed from the schema holds. 1 names the contract owner,
/// and nobody appends a private entry as an identity: it is refused on both routes.
#[test]
fn should_build_a_private_type_closed_to_new_entries_from_its_definition_as_from_its_schema() {
    let latest = PlatformVersion::latest();
    for (mode, expected) in [
        (0, CreationRestrictionMode::NoRestrictions),
        (2, CreationRestrictionMode::NoCreationAllowed),
    ] {
        let schema = private_note_schema_with_creation_mode(mode);
        let parsed = from_schema(&schema, latest).expect("valid schema");
        let definition =
            DocumentTypeDefinition::try_from_schema(&schema, latest).expect("definition");
        let typed = from_definition(&definition, latest)
            .unwrap_or_else(|error| panic!("mode {mode}: {error}"));
        assert_eq!(typed.creation_restriction_mode(), expected, "mode {mode}");
        assert_eq!(
            typed.creation_restriction_mode(),
            parsed.creation_restriction_mode()
        );
        assert_eq!(private_buckets_of(&typed), 1);
    }

    let schema = private_note_schema_with_creation_mode(1);
    let definition = DocumentTypeDefinition::try_from_schema(&schema, latest).expect("definition");
    for error in [
        from_definition(&definition, latest).expect_err("the contract owner appends no entry"),
        from_schema(&schema, latest).expect_err("the contract owner appends no entry"),
    ] {
        assert!(
            error
                .to_string()
                .contains("declares `creationRestrictionMode` 1"),
            "{error}"
        );
    }
}

/// A property drawn at random builds from a definition as from the schema the definition
/// writes back to, where `random_generated_from` admits the function: the range is read from
/// the definition's own bounds, under the same rules. Where no table admits it, the definition
/// is refused as the schema is.
#[test]
fn should_build_a_property_drawn_at_random_from_a_definition_as_from_its_schema() {
    use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
    use crate::data_contract::document_type::RandomRange;

    let drawing = PlatformVersion::latest();
    let drawn = |bounds: Value| {
        let mut payload = platform_value!({
            "type": "i8",
            "generatedFrom": { "function": "sys.random.uniform", "params": [] },
            "position": 1,
        });
        for (key, value) in bounds.into_btree_string_map().expect("bounds are a map") {
            payload.insert(key, value).expect("payload is a map");
        }
        note_schema(payload)
    };

    let schema = drawn(platform_value!({ "minimum": -5, "maximum": 100 }));
    let definition = DocumentTypeDefinition::try_from_schema(&schema, drawing).expect("reads");
    let built = from_definition(&definition, drawing).expect("builds");
    assert_eq!(
        compiled(&built),
        compiled(&from_schema(&schema, drawing).expect("registers")),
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
        let definition = DocumentTypeDefinition::try_from_schema(&drawn(bounds), drawing)
            .expect("reads, as the definition does not apply registration's rules");
        let error = from_definition(&definition, drawing).expect_err("expected a refusal");
        assert!(error.to_string().contains(needle), "{needle}: {error}");
    }

    // Where the table does not admit it the check of the definition does not know the name, as
    // the schema check does not
    let version_16 = PlatformVersion::get(16).expect("expected protocol version 16");
    let error = from_definition(&definition, version_16)
        .expect_err("expected protocol version 16 to refuse the function");
    assert!(
        error
            .to_string()
            .contains("names a function this protocol version does not admit"),
        "{error}"
    );
}

/// An index on a value drawn at random leaves out the documents that still wait for it, in a
/// definition as in a schema.
#[test]
fn should_hold_a_definition_to_the_rule_on_indexes_of_a_drawn_value() {
    let platform_version = PlatformVersion::latest();
    let schema = |index: Value| {
        platform_value!({
            "type": "object",
            "documentsMutable": false,
            "properties": {
                "rarity": {
                    "type": "u8", "minimum": 1, "maximum": 6, "position": 0,
                    "generatedFrom": { "function": "sys.random.uniform", "params": [] }
                }
            },
            "indices": [index],
            "additionalProperties": false,
        })
    };
    for (index, admitted) in [
        (
            platform_value!({ "name": "byRarity", "properties": [{ "rarity": "asc" }] }),
            false,
        ),
        (
            platform_value!({
                "name": "byRarity", "properties": [{ "rarity": "asc" }], "skipIfAbsent": ["rarity"]
            }),
            true,
        ),
    ] {
        let schema = schema(index);
        let definition = DocumentTypeDefinition::try_from_schema(&schema, platform_version)
            .expect("the schema reads");
        match (
            from_definition(&definition, platform_version),
            from_schema(&schema, platform_version),
        ) {
            (Ok(built), Ok(parsed)) => {
                assert!(admitted);
                assert_eq!(compiled(&built), compiled(&parsed));
            }
            (Err(built), Err(parsed)) => {
                assert!(!admitted, "{built}");
                assert_eq!(built.to_string(), parsed.to_string());
                assert!(built
                    .to_string()
                    .contains("add \"skipIfAbsent\": [\"rarity\"]"));
            }
            (built, parsed) => panic!("{built:?} from the definition, {parsed:?} from the schema"),
        }
    }
}
