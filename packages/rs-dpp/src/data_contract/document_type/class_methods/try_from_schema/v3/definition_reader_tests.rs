//! The stages after the core parse, and the checks across a contract's document types, that
//! read a property's schema read it from the definition of a type built from one: a contract
//! built from its definitions builds as one built from its schemas, or is refused alike, and is
//! built alike whatever the build is handed for the schemas the definitions write back to
//! (`written_back_decoy`). Each case reaches one reader through a `$ref` to a definition.

use crate::data_contract::config::moderation::{ContractModerationConfig, ContractModerators};
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::class_methods::written_back_decoy;
use crate::data_contract::document_type::definition::{DocumentTypeDefinition, SchemaDefinitions};
use crate::data_contract::document_type::serialized_version::DocumentTypeInSerializationFormat;
use crate::data_contract::document_type::ContractSchemaDefinitions;
use crate::data_contract::document_type::DocumentType;
use crate::validation::operations::ProtocolValidationOperation;
use crate::ProtocolError;
use platform_value::{Identifier, Value};
use platform_version::version::PlatformVersion;
use serde_json::{json, Value as JsonValue};
use std::collections::BTreeMap;

/// A contract's document types and `$defs`, as schemas.
struct Contract {
    what: &'static str,
    types: Vec<(&'static str, JsonValue)>,
    defs: Option<JsonValue>,
    config: DataContractConfig,
}

/// What a build of a contract's document types gives: each type as it compiles, or the
/// refusal, and the operations it records.
type Built = (
    Result<BTreeMap<String, DocumentTypeInSerializationFormat>, String>,
    Vec<ProtocolValidationOperation>,
);

/// `defs`, the `$defs` of a contract that sizes its integers, with each `"type": "integer"`
/// naming the type its bounds give (`DocumentType::schema_defs_naming_integer_types`).
fn naming_integer_types(defs: JsonValue) -> JsonValue {
    let defs: BTreeMap<String, Value> = defs
        .as_object()
        .expect("expected `$defs` to be an object")
        .iter()
        .map(|(name, schema)| (name.clone(), Value::from(schema.clone())))
        .collect();
    let named =
        DocumentType::schema_defs_naming_integer_types(&defs, true, PlatformVersion::latest())
            .expect("expected the integer types to be named")
            .unwrap_or(defs);
    JsonValue::Object(
        named
            .into_iter()
            .map(|(name, schema)| {
                let schema = schema
                    .try_into_validating_json()
                    .expect("expected a definition to convert to JSON");
                (name, schema)
            })
            .collect(),
    )
}

fn schema_defs(contract: &Contract) -> Option<BTreeMap<String, Value>> {
    contract.defs.as_ref().map(|defs| {
        defs.as_object()
            .expect("expected `$defs` to be an object")
            .iter()
            .map(|(name, schema)| (name.clone(), Value::from(schema.clone())))
            .collect()
    })
}

fn compiled(
    built: Result<BTreeMap<String, DocumentType>, ProtocolError>,
    schema_defs: Option<&BTreeMap<String, Value>>,
) -> Result<BTreeMap<String, DocumentTypeInSerializationFormat>, String> {
    built
        .map(|types| {
            types
                .iter()
                .map(|(name, document_type)| {
                    let compiled = DocumentTypeInSerializationFormat::try_from_document_type(
                        document_type.as_ref(),
                        ContractSchemaDefinitions::of_schema_defs(schema_defs),
                        PlatformVersion::latest(),
                    )
                    .expect("expected the document type to compile");
                    (name.clone(), compiled)
                })
                .collect()
        })
        .map_err(|error| format!("{error:?}"))
}

fn from_schemas(contract: &Contract, full_validation: bool) -> Built {
    let schema_defs = schema_defs(contract);
    let mut operations = Vec::new();
    let built = DocumentType::create_document_types_from_document_schemas(
        Identifier::new([7; 32]),
        1,
        contract.config.version(),
        contract
            .types
            .iter()
            .map(|(name, schema)| (name.to_string(), Value::from(schema.clone())))
            .collect(),
        schema_defs.as_ref(),
        &BTreeMap::new(),
        &contract.config,
        full_validation,
        false,
        &mut operations,
        PlatformVersion::latest(),
    );
    (compiled(built, schema_defs.as_ref()), operations)
}

fn from_definitions(contract: &Contract, full_validation: bool) -> Built {
    let platform_version = PlatformVersion::latest();
    let schema_defs = schema_defs(contract);
    let definitions = schema_defs.as_ref().map(|schema_defs| {
        SchemaDefinitions::try_from_schema_defs(schema_defs, platform_version)
            .expect("expected the `$defs` to read as definitions")
    });
    let document_definitions: BTreeMap<String, DocumentTypeDefinition> = contract
        .types
        .iter()
        .map(|(name, schema)| {
            let definition = DocumentTypeDefinition::try_from_schema(
                &Value::from(schema.clone()),
                platform_version,
            )
            .unwrap_or_else(|error| panic!("{name} does not read as a definition: {error}"));
            (name.to_string(), definition)
        })
        .collect();
    let mut operations = Vec::new();
    let built = DocumentType::create_document_types_from_definitions(
        Identifier::new([7; 32]),
        1,
        contract.config.version(),
        &document_definitions,
        definitions.as_ref(),
        &BTreeMap::new(),
        &contract.config,
        full_validation,
        false,
        None,
        &mut operations,
        platform_version,
    );
    (compiled(built, schema_defs.as_ref()), operations)
}

fn config() -> DataContractConfig {
    DataContractConfig::default_for_version(PlatformVersion::latest())
        .expect("expected a default config")
}

fn barring_config() -> DataContractConfig {
    config().with_moderation(Some(ContractModerationConfig {
        banlist: true,
        suspensions: false,
        moderators: ContractModerators::ContractOwner,
        warnings: false,
    }))
}

fn identifier(position: u64, refers_to: JsonValue) -> JsonValue {
    json!({
        "type": "array",
        "byteArray": true,
        "minItems": 32,
        "maxItems": 32,
        "contentMediaType": "application/x.dash.dpp.identifier",
        "position": position,
        "refersTo": refers_to,
    })
}

/// The `status` definition, beside one named before it, so that a lookup by the wrong name finds
/// another.
fn status_definition() -> JsonValue {
    json!({
        "aside": { "type": "string", "maxLength": 3 },
        "status": { "type": "string", "enum": ["open", "closed"], "maxLength": 10 },
    })
}

/// A type of `state` (a `$ref` to the `status` definition) and `label`, declaring `extra`.
fn stated(extra: JsonValue) -> JsonValue {
    let mut schema = json!({
        "type": "object",
        "documentsMutable": true,
        "properties": {
            "state": { "$ref": "#/$defs/status", "position": 0 },
            "label": { "type": "string", "maxLength": 20, "position": 1 },
        },
        "required": ["state"],
        "additionalProperties": false,
    });
    for (keyword, value) in extra.as_object().expect("expected keywords").iter() {
        schema[keyword] = value.clone();
    }
    schema
}

/// The contracts, each named by the reader it reaches and whether it is made to build.
fn contracts() -> Vec<Contract> {
    let mut contracts = Vec::new();
    let one = |what, schema: JsonValue, defs: JsonValue, config| Contract {
        what,
        types: vec![("note", schema)],
        defs: Some(defs),
        config,
    };
    for (what, constant) in [("rule enum builds", "open"), ("rule enum refused", "opne")] {
        contracts.push(one(
            what,
            stated(json!({
                "propertyConstraints": { "rule": { "equal": ["state", { "const": constant }] } }
            })),
            status_definition(),
            config(),
        ));
    }
    // An `enum` value that is no text admits no text, the text it prints as included
    contracts.push(one(
        "rule enum of a number refused",
        stated(json!({
            "propertyConstraints": { "rule": { "equal": ["state", { "const": "7" }] } }
        })),
        json!({
            "aside": { "type": "string", "maxLength": 3 },
            "status": { "type": "string", "enum": ["open", 7], "maxLength": 10 },
        }),
        config(),
    ));
    for (what, constant) in [
        ("immutable enum builds", "open"),
        ("immutable enum refused", "opne"),
    ] {
        contracts.push(one(
            what,
            stated(json!({
                "immutable": [{
                    "property": "label",
                    "when": { "equal": ["state", { "const": constant }] },
                }]
            })),
            status_definition(),
            config(),
        ));
    }
    for (what, constant) in [
        ("retractedWhen enum builds", "open"),
        ("retractedWhen enum refused", "opne"),
    ] {
        contracts.push(one(
            what,
            stated(json!({
                "retractedWhen": { "equal": ["state", { "const": constant }] }
            })),
            status_definition(),
            barring_config(),
        ));
    }
    // The elements of a typed array, which a `contains` reads: declared in place, and through a
    // `$ref`, which the walk of the properties refuses before any rule is read
    let tagged = |items: JsonValue, constant: &str| {
        json!({
            "type": "object",
            "properties": {
                "tags": {
                    "type": "array",
                    "maxItems": 3,
                    "items": items,
                    "position": 0,
                },
            },
            "propertyConstraints": { "rule": { "contains": ["tags", { "const": constant }] } },
            "additionalProperties": false,
        })
    };
    for (what, items, constant) in [
        (
            "items enum builds",
            json!({ "type": "string", "enum": ["a", "b"], "maxLength": 1 }),
            "a",
        ),
        (
            "items enum refused",
            json!({ "type": "string", "enum": ["a", "b"], "maxLength": 1 }),
            "z",
        ),
        (
            "items through a $ref",
            json!({ "$ref": "#/$defs/tag" }),
            "a",
        ),
        (
            "items through a missing definition",
            json!({ "$ref": "#/$defs/missing" }),
            "a",
        ),
    ] {
        contracts.push(one(
            what,
            tagged(items, constant),
            json!({ "tag": { "type": "string", "enum": ["a", "b"], "maxLength": 1 } }),
            config(),
        ));
    }
    // The property a type sums, declared through a `$ref`, with its bounds
    for (what, minimum, maximum, ttl) in [
        ("summed bounds build", json!(0), json!(100), false),
        (
            "summed bounds widen",
            json!(0),
            json!(4_000_000_000u64),
            false,
        ),
        (
            "summed bounds refused",
            json!(-1_000_000_000_000_000i64),
            json!(1_000_000_000_000_000i64),
            false,
        ),
        (
            "expiring bounds refused",
            json!(-5_000_000_000_000_000i64),
            json!(10),
            true,
        ),
    ] {
        let mut schema = json!({
            "type": "object",
            "documentsSummable": "amount",
            "properties": { "amount": { "$ref": "#/$defs/amount", "position": 0 } },
            "required": ["amount"],
            "additionalProperties": false,
        });
        if ttl {
            schema["ttl"] = json!(3600);
            schema["required"] = json!(["amount", "$createdAt"]);
        }
        contracts.push(one(
            what,
            schema,
            // `amount` names the type these bounds gave it before a property named one
            naming_integer_types(json!({
                "aside": { "type": "i8", "minimum": -1, "maximum": 1 },
                "amount": { "type": "integer", "minimum": minimum, "maximum": maximum },
            })),
            config(),
        ));
    }
    // Across types: a `countOf` constant held to another type's `enum`, and a read of a
    // referenced document's property held to its `enum`
    for (what, constant) in [
        ("countOf enum builds", "open"),
        ("countOf enum refused", "opne"),
    ] {
        contracts.push(Contract {
            what,
            types: vec![
                (
                    "store",
                    json!({
                        "type": "object",
                        "documentsCountable": true,
                        "properties": { "status": { "$ref": "#/$defs/status", "position": 0 } },
                        "required": ["status"],
                        "indices": [{
                            "name": "byOwnerStatus",
                            "properties": [{ "$ownerId": "asc" }, { "status": "asc" }],
                            "countable": "countable",
                        }],
                        "additionalProperties": false,
                    }),
                ),
                (
                    "seller",
                    json!({
                        "type": "object",
                        "properties": { "note": { "type": "string", "maxLength": 20, "position": 0 } },
                        "propertyConstraints": {
                            "rule": {
                                "lessThanOrEqual": [
                                    {
                                        "countOf": [
                                            "store",
                                            { "$ownerId": "$ownerId", "status": { "const": constant } }
                                        ]
                                    },
                                    10
                                ]
                            }
                        },
                        "additionalProperties": false,
                    }),
                ),
            ],
            defs: Some(status_definition()),
            config: config(),
        });
    }
    for (what, constant) in [
        ("referenced enum builds", "closed"),
        ("referenced enum refused", "paused"),
    ] {
        contracts.push(Contract {
            what,
            types: vec![
                (
                    "zpoll",
                    json!({
                        "type": "object",
                        "documentsMutable": false,
                        "properties": { "status": { "$ref": "#/$defs/status", "position": 0 } },
                        "required": ["status", "$createdAt"],
                        "additionalProperties": false,
                    }),
                ),
                (
                    "vote",
                    json!({
                        "type": "object",
                        "documentsMutable": true,
                        "canBeDeleted": true,
                        "properties": {
                            "pollId": identifier(
                                0,
                                json!({ "type": "deletableDocument", "documentType": "zpoll" }),
                            ),
                        },
                        "required": ["pollId", "$createdAt", "$updatedAt"],
                        "propertyConstraints": {
                            "rule": {
                                "notEqual": [
                                    { "referenced": ["pollId", "status"] },
                                    { "const": constant }
                                ]
                            }
                        },
                        "additionalProperties": false,
                    }),
                ),
            ],
            defs: Some(status_definition()),
            config: config(),
        });
    }
    contracts
}

/// The operations a build recorded, the size of each schema left out: a definition is billed
/// by the bytes it encodes to, a schema by the values it holds, and nothing else differs.
fn without_sizes(operations: &[ProtocolValidationOperation]) -> Vec<ProtocolValidationOperation> {
    operations
        .iter()
        .map(|operation| match operation {
            ProtocolValidationOperation::DocumentTypeSchemaValidationForSize(_) => {
                ProtocolValidationOperation::DocumentTypeSchemaValidationForSize(0)
            }
            operation => operation.clone(),
        })
        .collect()
}

/// The decoys the build is handed for the schemas and `$defs` the definitions write back to.
fn decoys() -> Vec<written_back_decoy::Decoy> {
    vec![
        (
            Value::from(json!({
                "type": "object",
                "properties": { "status": { "type": "string", "enum": ["z"], "position": 0 } },
                "additionalProperties": false,
            })),
            Some(BTreeMap::from([
                (
                    "status".to_string(),
                    Value::from(json!({ "type": "string", "enum": ["z"], "maxLength": 1 })),
                ),
                (
                    "amount".to_string(),
                    Value::from(json!({ "type": "i8", "minimum": -1, "maximum": 1 })),
                ),
            ])),
        ),
        (Value::Text("no schema".to_string()), None),
    ]
}

/// Each contract builds from its definitions as from its schemas, or is refused alike, with or
/// without the rules of registration, and alike whatever the build is handed for the schemas;
/// under the rules of registration each reader both admits a contract and refuses one with the
/// refusal it gives.
#[test]
fn should_read_each_property_schema_from_the_definitions_as_from_the_schemas() {
    let mut differences = Vec::new();
    let mut outcomes: BTreeMap<(&str, bool), Result<(), String>> = BTreeMap::new();
    for contract in contracts() {
        for full_validation in [true, false] {
            let at = format!("{} (full validation: {full_validation})", contract.what);
            let (schemas, schema_operations) = from_schemas(&contract, full_validation);
            let (definitions, definition_operations) = from_definitions(&contract, full_validation);
            // The schema check refuses a schema with an error of its own, and the check of a
            // definition the definition with its own: there the two agree on the verdict
            let both_refused_by_their_checks = matches!(
                (&schemas, &definitions),
                (Err(schemas), Err(definitions))
                    if schemas.contains("JsonSchemaError")
                        && definitions.contains("InvalidDocumentTypeDefinitionError")
            );
            if schemas != definitions && !both_refused_by_their_checks {
                differences.push(format!(
                    "{at}: from its schemas {schemas:?}, from its definitions {definitions:?}"
                ));
            }
            if without_sizes(&schema_operations) != without_sizes(&definition_operations) {
                differences.push(format!(
                    "{at}: records {schema_operations:?} from its schemas and \
                     {definition_operations:?} from its definitions"
                ));
            }
            for decoy in decoys() {
                let with = written_back_decoy::with_decoy(decoy, || {
                    from_definitions(&contract, full_validation)
                });
                if with != (definitions.clone(), definition_operations.clone()) {
                    differences.push(format!("{at}: built otherwise with a decoy: {with:?}"));
                }
            }
            outcomes.insert((contract.what, full_validation), definitions.map(|_| ()));
        }
    }
    assert!(differences.is_empty(), "{}", differences.join("\n"));
    let outcome = |what: &str| {
        outcomes
            .get(&(what, true))
            .unwrap_or_else(|| panic!("{what} was not built"))
            .clone()
    };
    for (what, needle) in [
        ("rule enum refused", "not one of its enum values"),
        (
            "rule enum of a number refused",
            "not one of its enum values",
        ),
        ("immutable enum refused", "not one of its enum values"),
        ("retractedWhen enum refused", "not one of its enum values"),
        ("items enum refused", "not one of its enum values"),
        ("summed bounds refused", "whose values may pass"),
        ("expiring bounds refused", "sets `ttl` and sums"),
        ("countOf enum refused", "not one of its enum values"),
        ("referenced enum refused", "not one of its enum values"),
        (
            "items through a $ref",
            "the element of an array does not take `$ref`",
        ),
        // The depth walk, first, finds no such definition
        (
            "items through a missing definition",
            "`#/$defs/missing` does not resolve within the document schema",
        ),
    ] {
        let refusal = outcome(what).expect_err(what);
        assert!(refusal.contains(needle), "{what}: {refusal}");
    }
    for what in [
        "rule enum builds",
        "immutable enum builds",
        "retractedWhen enum builds",
        "items enum builds",
        "summed bounds build",
        "summed bounds widen",
        "countOf enum builds",
        "referenced enum builds",
    ] {
        outcome(what).unwrap_or_else(|refusal| panic!("{what}: {refusal}"));
    }
}
