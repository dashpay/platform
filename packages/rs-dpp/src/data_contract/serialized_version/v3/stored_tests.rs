//! A contract stored as its typed definitions alone (format version 3, from protocol version
//! 16) against the oracle: the same contract stored in format version 2, holding the schemas
//! its definitions write back to with each document type compiled from them, as protocol
//! version 15 stores a contract.
//!
//! Every system contract, every contract of the mainnet and testnet corpus and the contracts
//! written here is built from its definitions and stored both ways. The contract read back
//! from format version 3, whose document types are built from the definitions as it is read,
//! must be the one built; the document types it compiles to (computed here, stored nowhere),
//! the bytes a query answers with, its verdict on every document, and what the three readers
//! of a stored contract's declaration say of it must be those of the contract read back from
//! format version 2. Nothing done with the contract read back from format version 3 on a
//! node's consensus path may write a schema back, which is counted (`write_backs`).
//!
//! The update check is held to the same oracle beside the typed rules
//! (`validate_update/definitions/tests.rs`), over the same contracts and every generated
//! change of them.

use super::DataContractInSerializationFormatV3;
use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::accessors::{
    DocumentTypeV0Getters, DocumentTypeV2Getters,
};
use crate::data_contract::document_type::class_methods::{
    referenced_reads_error, where_condition_literal_error,
};
use crate::data_contract::document_type::property_constraints::DocumentSystemValues;
use crate::data_contract::document_type::random_document::CreateRandomDocument;
use crate::data_contract::document_type::serialized_version::DocumentTypeInSerializationFormat;
use crate::data_contract::document_type::{
    write_backs, DocumentReferenceKind, DocumentType, WhereCondition, WhereLiteral,
    WhereLiteralKind, WhereNotEqualBound, WhereOrdering, WhereOrderingBound,
};
use crate::data_contract::methods::validate_document::DataContractDocumentValidationMethodsV0;
use crate::data_contract::schema::DataContractSchemaMethodsV0;
use crate::data_contract::serialized_version::test_storage::{
    loaded_from_storage, schema_storage_bytes,
};
use crate::data_contract::serialized_version::v1::DataContractInSerializationFormatV1;
use crate::data_contract::serialized_version::{
    DataContractInSerializationFormat, TransitionContractFormat,
};
use crate::data_contract::DataContract;
use crate::document::DocumentV0Getters;
use crate::serialization::{
    PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted,
    PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted,
    PlatformSerializableWithPlatformVersion,
};
use crate::system_data_contracts::{load_system_data_contract, SystemDataContract};
use crate::validation::operations::ProtocolValidationOperation;
use crate::version::PlatformVersion;
use platform_serialization::PLATFORM_BINCODE_CONFIG;
use platform_value::string_encoding::{decode, Encoding};
use platform_value::{Identifier, Value};
use platform_version::version::PLATFORM_VERSIONS;
use rand::rngs::StdRng;
use rand::SeedableRng;
use serde_json::{json, Value as JsonValue};
use std::collections::{BTreeMap, BTreeSet};

/// The contracts of the mainnet and testnet corpus: with the 12 system contracts, 761.
const CORPUS_CONTRACTS: usize = 749;

// ---- the contracts ----

/// Every contract of the mainnet and testnet corpus, as Drive loads it, its integer types
/// named ([`DataContract::naming_integer_types`]).
fn corpus_contracts() -> Vec<(String, DataContract)> {
    let platform_version = PlatformVersion::latest();
    include_str!("../../../../tests/fixtures/contract_corpus/mainnet.jsonl")
        .lines()
        .map(|line| ("mainnet", line))
        .chain(
            include_str!("../../../../tests/fixtures/contract_corpus/testnet.jsonl")
                .lines()
                .map(|line| ("testnet", line)),
        )
        .map(|(network, line)| {
            let line: JsonValue = serde_json::from_str(line).expect("expected a JSON corpus line");
            let id = line["id"].as_str().expect("expected a contract id");
            let bytes = decode(
                line["data"].as_str().expect("expected contract bytes"),
                Encoding::Base64,
            )
            .expect("expected base64 contract bytes");
            // With each integer property naming the type it is stored as, which the corpus,
            // registered before protocol version 16, left to its bounds
            let contract =
                DataContract::versioned_deserialize_trusted(&bytes, false, platform_version)
                    .expect("expected a corpus contract to load")
                    .naming_integer_types(platform_version)
                    .expect("expected a corpus contract to name its integer types");
            (format!("{network} {id}"), contract)
        })
        .collect()
}

/// Every system contract the latest protocol version has, holding JSON schemas, as a contract
/// read from state stored before protocol version 16 does. A system contract is loaded held
/// as its definitions from that version, so each is given the schemas they write back to.
fn system_contracts() -> Vec<(String, DataContract)> {
    SystemDataContract::ALL
        .into_iter()
        // A reserved slot, with no contract at any version
        .filter(|system_contract| *system_contract != SystemDataContract::FeatureFlags)
        .map(|system_contract| {
            let contract = load_system_data_contract(system_contract, PlatformVersion::latest())
                .unwrap_or_else(|error| panic!("{system_contract:?} does not load: {error}"))
                .into_schema_holding();
            (format!("system {system_contract:?}"), contract)
        })
        .collect()
}

fn identifier(position: u64, refers_to: Option<JsonValue>) -> JsonValue {
    let mut property = json!({
        "type": "array",
        "byteArray": true,
        "minItems": 32,
        "maxItems": 32,
        "contentMediaType": "application/x.dash.dpp.identifier",
        "position": position,
    });
    if let Some(refers_to) = refers_to {
        property["refersTo"] = refers_to;
    }
    property
}

/// A contract of `schemas` and `schema_defs`, read as a node reads a stored contract, without
/// validation: what it declares need not register.
fn written_contract(
    seed: u8,
    schemas: Vec<(&str, JsonValue)>,
    schema_defs: Option<JsonValue>,
) -> DataContract {
    let platform_version = PlatformVersion::latest();
    let format = DataContractInSerializationFormatV1 {
        id: Identifier::new([seed; 32]),
        config: DataContractConfig::default_for_version(platform_version)
            .expect("expected a default config"),
        version: 1,
        owner_id: Identifier::new([seed.wrapping_add(1); 32]),
        schema_defs: schema_defs.map(|defs| {
            Value::from(defs)
                .into_btree_string_map()
                .expect("expected a map of definitions")
        }),
        document_schemas: schemas
            .into_iter()
            .map(|(name, schema)| (name.to_string(), Value::from(schema)))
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
    DataContract::try_from_platform_versioned(format.into(), false, &mut vec![], platform_version)
        .expect("expected the written contract to load")
}

/// Contracts written for what the three readers of a stored contract read: a poll with an
/// `enum` it declares and one it takes from the contract's `$defs`, integers with and without
/// bounds, a byte array, and votes whose rules read the poll through a reference; and types
/// that sum a property whose bounds are within the contested limit, past it, left out, and
/// taken from the `$defs`.
fn written_contracts() -> Vec<(String, DataContract)> {
    let poll = json!({
        "type": "object",
        "documentsMutable": false,
        "properties": {
            "question": { "type": "string", "minLength": 1, "maxLength": 512, "position": 0 },
            "option0": { "type": "string", "minLength": 1, "maxLength": 100, "position": 1 },
            "option1": { "type": "string", "minLength": 1, "maxLength": 100, "position": 2 },
            "multiChoice": { "type": "boolean", "position": 3 },
            "endsAt": { "type": "u64", "minimum": 10, "maximum": 9007199254740991u64, "position": 4 },
            "status": { "type": "string", "enum": ["open", "closed"], "maxLength": 10, "position": 5 },
            "kind": { "$ref": "#/$defs/kind", "position": 6 },
            "round": { "$ref": "#/$defs/round", "position": 7 },
            "weight": { "type": "i64", "position": 8 },
            "curatorId": identifier(9, None),
            "payload": { "type": "array", "byteArray": true, "minItems": 2, "maxItems": 4, "position": 10 },
            "details": {
                "type": "object",
                "properties": {
                    "level": { "type": "i8", "minimum": -5, "maximum": 5, "position": 0 },
                    "tag": { "type": "string", "enum": ["a", "b"], "maxLength": 3, "position": 1 }
                },
                "additionalProperties": false,
                "position": 11
            }
        },
        "required": ["question", "option0", "$createdAt"],
        "additionalProperties": false,
    });
    let vote = json!({
        "type": "object",
        "documentsMutable": true,
        "canBeDeleted": true,
        "properties": {
            "pollId": identifier(0, Some(json!({ "type": "deletableDocument", "documentType": "poll" }))),
            "pollOwnerId": identifier(1, None),
            "choice": { "type": "u8", "minimum": 0, "maximum": 9, "position": 2 },
            "label": { "type": "string", "maxLength": 20, "position": 3 },
        },
        "required": ["pollId", "pollOwnerId", "choice", "$createdAt", "$updatedAt"],
        "propertyConstraints": {
            "castBeforeTheEnd": {
                "lessThan": [
                    "$createdAt",
                    { "ifAbsent": [{ "referenced": ["pollId", "endsAt"] }, 9007199254740991u64] }
                ]
            },
            "singleChoicePoll": { "equal": [{ "referenced": ["pollId", "multiChoice"] }, 0] },
            "pollIsOpen": {
                "notEqual": [{ "referenced": ["pollId", "status"] }, { "const": "closed" }]
            },
            "pollIsNoStatus": {
                "notEqual": [{ "referenced": ["pollId", "status"] }, { "const": "clsed" }]
            },
            "pollIsOfAKind": {
                "notEqual": [{ "referenced": ["pollId", "kind"] }, { "const": "public" }]
            },
            "pollIsOfNoKind": {
                "notEqual": [{ "referenced": ["pollId", "kind"] }, { "const": "pblic" }]
            },
            "ownPoll": {
                "equal": [{ "referenced": ["pollId", "$ownerId"] }, "pollOwnerId"]
            },
            "labelIsTheStatus": {
                "equal": ["label", { "referenced": ["pollId", "status"] }]
            },
            "labelIsTheKind": {
                "equal": ["label", { "referenced": ["pollId", "kind"] }]
            }
        },
        "additionalProperties": false,
    });
    let definitions = json!({
        "kind": { "type": "string", "enum": ["public", "private"], "maxLength": 10 },
        "round": { "type": "u8", "minimum": 1, "maximum": 3 },
        "amount": { "type": "i8", "minimum": -100, "maximum": 100 },
        "wideAmount": { "type": "i64", "minimum": -1, "maximum": 9007199254740991u64 },
    });
    let summing = |amount: JsonValue| {
        json!({
            "type": "object",
            "documentsSummable": "amount",
            "documentsMutable": false,
            "canBeDeleted": false,
            "properties": {
                "amount": amount,
                "label": { "type": "string", "maxLength": 20, "position": 1 },
            },
            "required": ["amount"],
            "additionalProperties": false,
        })
    };
    vec![
        (
            "written pollr".to_string(),
            written_contract(
                40,
                vec![("poll", poll), ("vote", vote)],
                Some(definitions.clone()),
            ),
        ),
        (
            "written sums".to_string(),
            written_contract(
                41,
                vec![
                    (
                        "within",
                        summing(
                            json!({ "type": "i16", "minimum": -1000, "maximum": 1000, "position": 0 }),
                        ),
                    ),
                    (
                        "past",
                        summing(
                            json!({ "type": "i64", "minimum": -1, "maximum": 9007199254740991u64, "position": 0 }),
                        ),
                    ),
                    (
                        "halfBounded",
                        summing(json!({ "type": "i64", "minimum": -5, "position": 0 })),
                    ),
                    (
                        "unbounded",
                        summing(json!({ "type": "i64", "position": 0 })),
                    ),
                    (
                        "referredWithin",
                        summing(json!({ "$ref": "#/$defs/amount", "position": 0 })),
                    ),
                    (
                        "referredPast",
                        summing(json!({ "$ref": "#/$defs/wideAmount", "position": 0 })),
                    ),
                ],
                Some(definitions),
            ),
        ),
    ]
}

fn every_contract() -> Vec<(String, DataContract)> {
    let corpus = corpus_contracts();
    assert_eq!(corpus.len(), CORPUS_CONTRACTS);
    system_contracts()
        .into_iter()
        .chain(corpus)
        .chain(written_contracts())
        .collect()
}

// ---- a contract stored both ways ----

/// A contract built from its definitions, and read back from both stored formats.
struct Stored {
    label: String,
    /// Built from format version 3 as a node loads a contract, without validation.
    built: DataContract,
    /// The bytes the latest protocol version stores it as: format version 3, the definitions
    /// alone.
    bytes: Vec<u8>,
    /// Read back from those bytes: held as definitions.
    from_definitions: DataContract,
    /// The bytes of the oracle: format version 2, the schemas the definitions write back to
    /// with each document type compiled from them.
    schema_bytes: Vec<u8>,
    /// Read back from those: holding the schemas the definitions write back to.
    from_schemas: DataContract,
}

/// `contract` built from its definitions and stored both ways. The first return is the count
/// of schemas written back while the contract was built, stored as definitions and read back.
fn stored(label: &str, contract: &DataContract) -> (u64, Stored) {
    let platform_version = PlatformVersion::latest();
    let format = DataContractInSerializationFormat::try_from_data_contract_with_definitions(
        contract,
        platform_version,
    )
    .unwrap_or_else(|error| panic!("{label} does not read as definitions: {error}"));
    let before = write_backs();
    let built =
        DataContract::try_from_platform_versioned(format, false, &mut vec![], platform_version)
            .unwrap_or_else(|error| panic!("{label} does not build: {error}"));
    let bytes = built
        .serialize_to_storage_bytes(platform_version)
        .unwrap_or_else(|error| panic!("{label} is not stored: {error}"));
    let from_definitions = loaded_from_storage(&bytes, platform_version)
        .unwrap_or_else(|error| panic!("{label} is not read back: {error}"));
    let written_back = write_backs() - before;
    let schema_bytes = schema_storage_bytes(&built, platform_version)
        .unwrap_or_else(|error| panic!("{label} is not stored with its schemas: {error}"));
    let from_schemas = loaded_from_storage(&schema_bytes, platform_version)
        .unwrap_or_else(|error| panic!("{label} is not read back from its schemas: {error}"));
    (
        written_back,
        Stored {
            label: label.to_string(),
            built,
            bytes,
            from_definitions,
            schema_bytes,
            from_schemas,
        },
    )
}

/// Each document type of `contract` as it compiles, by name.
fn compiled(contract: &DataContract) -> BTreeMap<String, DocumentTypeInSerializationFormat> {
    contract
        .document_types()
        .iter()
        .map(|(name, document_type)| {
            let compiled = DocumentTypeInSerializationFormat::try_from_document_type(
                document_type.as_ref(),
                contract.contract_definitions(),
                PlatformVersion::latest(),
            )
            .unwrap_or_else(|error| panic!("{name} does not compile: {error}"));
            (name.clone(), compiled)
        })
        .collect()
}

/// A contract registered from definitions is stored as them alone, reads back as the contract
/// built, with its document types built from the definitions as it is read, compiles to the
/// document types the schema path compiles, and is stored again as the same bytes, with no
/// schema written back; the same contract read back from its schemas is stored again with its
/// schemas; and a query answers with the bytes the schema path answers with.
#[test]
fn should_read_every_contract_back_from_its_stored_definitions_as_it_was_built() {
    let platform_version = PlatformVersion::latest();
    let mut contracts = 0;
    let mut document_types = 0;
    let mut fully_validated = 0;
    let mut refused_under_full_validation = 0;
    let mut held_as_schemas = 0;
    for (label, contract) in every_contract() {
        let (written_back, stored) = stored(&label, &contract);
        assert_eq!(
            written_back, 0,
            "{label} wrote a schema back when built or stored"
        );
        contracts += 1;

        // Stored as its definitions alone: no schema, and no compiled document type
        assert_eq!(stored.bytes[0], 3, "{label}");
        let (format, consumed) =
            bincode::decode_from_slice::<DataContractInSerializationFormat, _>(
                &stored.bytes,
                PLATFORM_BINCODE_CONFIG,
            )
            .unwrap_or_else(|error| panic!("{label} does not decode: {error}"));
        assert_eq!(consumed, stored.bytes.len(), "{label}");
        let DataContractInSerializationFormat::V3(base) = &format else {
            panic!("{label} is not stored in format version 3");
        };
        assert!(format.document_schemas().is_empty() && format.schema_defs().is_none());
        // The definitions stored are the ones the contract holds, and its config as it holds it
        assert!(base
            .document_definitions
            .keys()
            .eq(stored.built.document_types().keys()));
        for (name, definition) in &base.document_definitions {
            assert_eq!(
                stored.built.document_types()[name].definition(),
                Some(definition),
                "{label} {name}"
            );
        }
        assert_eq!(base.definitions.as_ref(), stored.built.definitions());
        assert_eq!(&base.config, stored.built.config(), "{label}");
        // The stored bytes are the bytes a transition of the same contract carries it as
        assert_eq!(
            stored.bytes,
            bincode::encode_to_vec(
                DataContractInSerializationFormat::try_from_data_contract_with_definitions(
                    &stored.built,
                    platform_version,
                )
                .unwrap_or_else(|error| panic!("{label} is not carried: {error}")),
                PLATFORM_BINCODE_CONFIG,
            )
            .expect("expected the carried contract to encode"),
            "{label}"
        );

        // Read back, the contract built, holding definitions and no schema
        assert_eq!(stored.from_definitions, stored.built, "{label}");
        assert!(
            stored.from_definitions.held_definitions().is_some(),
            "{label}"
        );
        assert!(
            stored.from_schemas.held_definitions().is_none()
                || contract.document_types().is_empty() && contract.schema_defs().is_none(),
            "{label}"
        );

        // The document types it compiles to, computed here and stored nowhere, are those of
        // the schema path
        let before = write_backs();
        let from_definitions = compiled(&stored.from_definitions);
        // Stored again, the same bytes
        assert_eq!(
            stored
                .from_definitions
                .serialize_to_storage_bytes(platform_version)
                .expect("expected the contract to store again"),
            stored.bytes,
            "{label} is stored again as other bytes"
        );
        assert_eq!(
            write_backs(),
            before,
            "{label} wrote a schema back to compile or store"
        );
        assert!(
            !stored.from_definitions.has_written_back_schema(),
            "{label}"
        );
        assert_eq!(from_definitions, compiled(&stored.from_schemas), "{label}");
        document_types += from_definitions.len();

        // A contract read back from its schemas is stored as it is held, with its schemas:
        // the bytes it was read from, and never the definitions its schemas read as. A
        // contract with no document type and no `$defs` holds no schema, and is stored as
        // definitions whichever format it was read from
        let stored_from_schemas = stored
            .from_schemas
            .serialize_to_storage_bytes(platform_version)
            .unwrap_or_else(|error| panic!("{label} read from schemas is not stored: {error}"));
        if stored.from_schemas.is_held_as_definitions() {
            assert!(
                contract.document_types().is_empty() && contract.schema_defs().is_none(),
                "{label}"
            );
            assert_eq!(stored_from_schemas, stored.bytes, "{label}");
        } else {
            assert_eq!(
                stored_from_schemas, stored.schema_bytes,
                "{label} read back from its schemas is stored as other bytes"
            );
            held_as_schemas += 1;
        }

        // Bytes nothing vouches for are built from the definitions, to the same contract
        assert_eq!(
            DataContract::versioned_deserialize_untrusted(&stored.bytes, false, platform_version)
                .unwrap_or_else(|error| panic!("{label} is not read untrusted: {error}")),
            stored.built,
            "{label}"
        );
        // Under full validation the stored contract is read as the definitions it holds are
        // built. A contract today's rules admit is the same contract, the one a create or
        // update built before storing it. The rules of registration refuse some contracts
        // stored before them: such a contract is refused read back too, with the same error
        let from_base = DataContract::try_from_platform_versioned(
            DataContractInSerializationFormat::V3(base.clone()),
            true,
            &mut vec![],
            platform_version,
        );
        let validated =
            DataContract::versioned_deserialize_trusted(&stored.bytes, true, platform_version);
        match (from_base, validated) {
            (Ok(from_base), Ok(validated)) => {
                assert_eq!(validated, from_base, "{label}");
                assert_eq!(validated, stored.built, "{label}");
                fully_validated += 1;
            }
            (Err(from_base), Err(validated)) => {
                assert_eq!(validated.to_string(), from_base.to_string(), "{label}");
                refused_under_full_validation += 1;
            }
            (from_base, validated) => panic!(
                "{label}: fully validated, its definitions are {:?} and its stored bytes {:?}",
                from_base
                    .map(|_| "built")
                    .map_err(|error| error.to_string()),
                validated.map(|_| "read").map_err(|error| error.to_string()),
            ),
        }

        // A query without proof answers with the bytes the contract is stored in, which a
        // proof carries, whether it has read the contract or only its stored bytes, and
        // writes no schema back for it. A client reads the answer back as the contract held
        // as definitions
        let answered = stored
            .from_definitions
            .serialize_to_bytes_with_platform_version(platform_version)
            .expect("expected the contract in the format clients are given");
        assert_eq!(answered, stored.bytes, "{label}");
        assert_eq!(
            DataContract::carried_bytes_from_storage_bytes(&stored.bytes, platform_version)
                .expect("expected the stored contract in the format clients are given"),
            stored.bytes,
            "{label}"
        );
        assert!(
            !stored.from_definitions.has_written_back_schema(),
            "{label}"
        );
        assert_eq!(
            DataContract::versioned_deserialize_untrusted(&answered, false, platform_version)
                .unwrap_or_else(|error| panic!("{label}: the answer is not read: {error}")),
            stored.built,
            "{label}"
        );
        // The same contract stored with its schemas is answered with them, in the format
        // that holds schemas, as before. One with no document type and no `$defs` holds no
        // schema: read, it is held as definitions, none, and answered as them
        let answered_with_schemas = stored
            .from_schemas
            .serialize_to_bytes_with_platform_version(platform_version)
            .expect("expected the contract in the format clients are given");
        if stored.from_schemas.is_held_as_definitions() {
            assert_eq!(answered_with_schemas, stored.bytes, "{label}");
        } else {
            assert_eq!(answered_with_schemas[0], 1, "{label}");
            assert_eq!(
                DataContract::carried_bytes_from_storage_bytes(
                    &stored.schema_bytes,
                    platform_version
                )
                .expect("expected the stored contract in the format clients are given"),
                answered_with_schemas,
                "{label}"
            );
        }
        // Asked for its schemas it writes them back, and is the contract it was
        assert_eq!(stored.from_definitions, stored.built, "{label}");
        assert_eq!(
            stored
                .from_definitions
                .document_schemas()
                .into_iter()
                .map(|(name, schema)| (name, schema.clone()))
                .collect::<BTreeMap<_, _>>(),
            stored
                .from_schemas
                .document_schemas()
                .into_iter()
                .map(|(name, schema)| (name, schema.clone()))
                .collect::<BTreeMap<_, _>>(),
            "{label}"
        );
        assert_eq!(
            stored.from_definitions.schema_defs(),
            stored.from_schemas.schema_defs(),
            "{label}"
        );
    }
    println!(
        "{contracts} contracts, {document_types} document types, {fully_validated} read back \
         under full validation, {refused_under_full_validation} refused"
    );
    assert_eq!(
        contracts,
        SystemDataContract::ALL.len() - 1 + CORPUS_CONTRACTS + written_contracts().len()
    );
    assert_eq!(fully_validated + refused_under_full_validation, contracts);
    assert!(fully_validated > contracts / 2, "{fully_validated}");
    assert!(
        refused_under_full_validation > 0,
        "no contract is refused under full validation"
    );
    assert!(held_as_schemas > contracts / 2, "{held_as_schemas}");
}

// ---- documents ----

/// Documents of `document_type` to check: some it generates, and each with a property left
/// out, a property it does not declare, and each property replaced by values of other kinds.
fn documents(document_type: &DocumentType, rng: &mut StdRng) -> Vec<Value> {
    let platform_version = PlatformVersion::latest();
    let mut documents = vec![Value::Map(vec![])];
    for _ in 0..2 {
        let Ok(document) = document_type
            .as_ref()
            .random_document_with_rng(rng, platform_version)
        else {
            continue;
        };
        let properties = document.properties().clone();
        documents.push(Value::from(properties.clone()));
        let mut undeclared = properties.clone();
        undeclared.insert("notDeclared".to_string(), Value::U64(1));
        documents.push(Value::from(undeclared));
        for name in properties.keys().take(8) {
            let mut without = properties.clone();
            without.remove(name);
            documents.push(Value::from(without));
            for other in [
                Value::Null,
                Value::Bool(true),
                Value::I64(-1),
                Value::U64(u64::MAX),
                Value::Float(0.5),
                Value::Text(String::new()),
                Value::Text("x".repeat(600)),
                Value::Bytes(vec![1; 33]),
                Value::Array(vec![Value::U64(1), Value::U64(1)]),
                Value::Map(vec![(Value::Text("a".to_string()), Value::U64(1))]),
            ] {
                let mut replaced = properties.clone();
                replaced.insert(name.clone(), other);
                documents.push(Value::from(replaced));
            }
        }
    }
    documents
}

/// What document validation says of each of `documents` as a `name` of `contract`.
fn verdicts(contract: &DataContract, name: &str, documents: &[Value]) -> Vec<String> {
    documents
        .iter()
        .map(|document| {
            format!(
                "{:?}",
                contract.validate_document_properties(
                    name,
                    document.clone(),
                    &DocumentSystemValues::default(),
                    PlatformVersion::latest(),
                )
            )
        })
        .collect()
}

/// A document is judged alike, with the same errors, by a contract read back from its stored
/// definitions and by one read back from the schemas they write back to, and judging it
/// writes no schema back.
#[test]
fn should_validate_documents_as_a_contract_stored_with_its_schemas_does() {
    let mut rng = StdRng::seed_from_u64(4);
    let mut checked = 0;
    let mut refused = 0;
    let mut accepted = 0;
    for (label, contract) in every_contract() {
        let (_, stored) = stored(&label, &contract);
        for (name, document_type) in stored.from_definitions.document_types() {
            let documents = documents(document_type, &mut rng);
            let before = write_backs();
            let from_definitions = verdicts(&stored.from_definitions, name, &documents);
            assert_eq!(
                write_backs(),
                before,
                "{label} {name} wrote a schema back to check a document"
            );
            let from_schemas = verdicts(&stored.from_schemas, name, &documents);
            for ((document, from_definitions), from_schemas) in
                documents.iter().zip(&from_definitions).zip(&from_schemas)
            {
                assert_eq!(
                    from_definitions, from_schemas,
                    "{label} {name} judges {document:?} otherwise"
                );
                checked += 1;
                if from_definitions.contains("errors: []") {
                    accepted += 1;
                } else {
                    refused += 1;
                }
            }
        }
        assert!(
            !stored.from_definitions.has_written_back_schema(),
            "{label}"
        );
    }
    println!("{checked} documents: {accepted} accepted, {refused} refused");
    assert!(accepted > 1_000 && refused > 10_000, "{accepted} {refused}");
}

// ---- the readers of a stored contract's declaration ----

fn text(value: &str) -> WhereLiteral {
    WhereLiteral::Text(value.to_string())
}

/// `where` conditions a contract referring to a property might declare of it: literals of
/// every kind, alone, in a list and negated, and integers a property is ordered against.
fn conditions() -> Vec<WhereCondition> {
    let literals = vec![
        WhereLiteral::Integer(-1_000_000_000_000),
        WhereLiteral::Integer(-6),
        WhereLiteral::Integer(-1),
        WhereLiteral::Integer(0),
        WhereLiteral::Integer(2),
        WhereLiteral::Integer(5),
        WhereLiteral::Integer(11),
        WhereLiteral::Integer(101),
        WhereLiteral::Integer(1_000_000_000_000),
        WhereLiteral::Integer(i128::from(u64::MAX) + 1),
        WhereLiteral::Boolean(true),
        text(""),
        text("a"),
        text("c"),
        text("open"),
        text("clsed"),
        text("public"),
        text("pblic"),
        text("cafe"),
        text("CAFE"),
        text("cafecafecafe"),
        WhereLiteral::Text("x".repeat(600)),
        WhereLiteral::Text(Identifier::new([3; 32]).to_string(Encoding::Base58)),
    ];
    let mut conditions: Vec<WhereCondition> = literals
        .iter()
        .flat_map(|literal| {
            [
                WhereCondition::Constant(literal.clone()),
                WhereCondition::NotEqual(WhereNotEqualBound::Constant(literal.clone())),
            ]
        })
        .collect();
    conditions.extend(
        literals
            .windows(2)
            .map(|pair| WhereCondition::In(pair.to_vec())),
    );
    conditions.push(WhereCondition::In(vec![text("cafe"), text("CAFE")]));
    for ordering in [
        WhereOrdering::GreaterThan,
        WhereOrdering::GreaterThanOrEqual,
        WhereOrdering::LessThan,
        WhereOrdering::LessThanOrEqual,
    ] {
        for bound in [
            i128::MIN,
            -1_000_000_000_000,
            -5,
            0,
            1,
            3,
            5,
            9,
            10,
            100,
            9_007_199_254_740_991,
            i128::MAX,
        ] {
            conditions.push(WhereCondition::Ordering {
                ordering,
                bound: WhereOrderingBound::Constant(bound),
            });
        }
    }
    conditions
}

/// What the readers of a stored contract's declaration say of `contract`: of each summed
/// property against the contested limit, of every `where` condition on every property of
/// every document type, and of what every rule of the contract reads through a reference, of
/// every document type as the one referred to.
fn readings(contract: &DataContract, conditions: &[WhereCondition]) -> Vec<String> {
    let platform_version = PlatformVersion::latest();
    let definitions = contract.contract_definitions();
    let mut readings = Vec::new();
    for (name, document_type) in contract.document_types() {
        if let DocumentType::V2(v2) = document_type {
            readings.push(format!(
                "{name} sums {:?}",
                v2.summed_property_past_contested_limit(definitions, platform_version)
            ));
        }
        let referenced = document_type.as_ref();
        for property in referenced
            .flattened_properties()
            .keys()
            .map(String::as_str)
            .chain(["$ownerId", "$id", "notDeclared"])
        {
            let Some(kind) = WhereLiteralKind::of_referenced(referenced, property) else {
                continue;
            };
            for condition in conditions {
                readings.push(format!(
                    "{name}.{property} {condition:?}: {:?}",
                    where_condition_literal_error(
                        referenced,
                        definitions,
                        property,
                        kind,
                        condition
                    )
                ));
            }
        }
    }
    // Every rule that reads through a reference, of every document type as the one referred to
    for (declaring_name, declaring) in contract.document_types() {
        for (rule_name, rule) in declaring.property_constraints() {
            let references: BTreeSet<&str> = rule
                .referenced_reads()
                .into_iter()
                .map(|(reference, _, _)| reference)
                .collect();
            for reference in references {
                for (name, document_type) in contract.document_types() {
                    for kind in [
                        DocumentReferenceKind::Permanent,
                        DocumentReferenceKind::Moderated,
                        DocumentReferenceKind::Deletable,
                    ] {
                        for records_creator_id in [false, true] {
                            readings.push(format!(
                                "{declaring_name}.{rule_name} through {reference} of {name} \
                                 {kind:?} {records_creator_id}: {:?}",
                                referenced_reads_error(
                                    rule,
                                    &format!("rule \"{rule_name}\""),
                                    reference,
                                    kind,
                                    document_type.as_ref(),
                                    definitions,
                                    records_creator_id,
                                )
                            ));
                        }
                    }
                }
            }
        }
    }
    readings
}

/// The three readers of a stored contract's declaration say of a contract read back from its
/// stored definitions what they say of one read back from the schemas they write back to, and
/// read it with no schema written back.
#[test]
fn should_read_a_stored_contracts_declaration_as_from_its_schemas() {
    let all_conditions = conditions();
    // A corpus contract is read with a sample of the conditions, a written one with all
    let sample: Vec<WhereCondition> = all_conditions.iter().step_by(7).cloned().collect();
    let mut compared = 0;
    let mut refusals = 0;
    let mut sums_past_the_limit = 0;
    let mut rule_reads = 0;
    for (label, contract) in every_contract() {
        let (_, stored) = stored(&label, &contract);
        let conditions = if label.starts_with("written") {
            &all_conditions
        } else {
            &sample
        };
        let before = write_backs();
        let from_definitions = readings(&stored.from_definitions, conditions);
        assert_eq!(
            write_backs(),
            before,
            "{label} wrote a schema back to read its declaration"
        );
        assert!(
            !stored.from_definitions.has_written_back_schema(),
            "{label}"
        );
        let from_schemas = readings(&stored.from_schemas, conditions);
        assert_eq!(from_definitions.len(), from_schemas.len(), "{label}");
        for (from_definitions, from_schemas) in from_definitions.iter().zip(&from_schemas) {
            assert_eq!(from_definitions, from_schemas, "{label}");
            compared += 1;
            refusals += usize::from(from_definitions.contains("Ok(Some("));
            sums_past_the_limit += usize::from(from_definitions.contains(" sums Ok(Some("));
            rule_reads += usize::from(from_definitions.contains(" through "));
        }
    }
    println!(
        "{compared} readings: {refusals} refusals, {sums_past_the_limit} summed properties past \
         the contested limit, {rule_reads} of a rule's reads"
    );
    assert!(refusals > 1_000, "{refusals}");
    assert!(sums_past_the_limit >= 4, "{sums_past_the_limit}");
    assert!(rule_reads >= 100, "{rule_reads}");
}

// ---- the format itself ----

/// A contract holding JSON schemas is stored in the form it is held in: with its schemas, in format
/// version 2 as protocol version 15 stores it, its document types compiled in form 1, and read back
/// it is the contract stored. Nothing reads its schemas as definitions to store it. The same
/// contract held as the definitions its schemas read as is stored as them, in format version 3:
/// read back it holds them, declares the same document types, and is stored again as the same
/// bytes.
#[test]
fn should_store_a_contract_built_from_schemas_with_its_schemas_and_one_held_as_definitions_as_them()
{
    let platform_version = PlatformVersion::latest();
    let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");

    // A contract a node of protocol version 15 holds, its schemas saying `"type": "integer"`,
    // is stored from protocol version 16 as protocol version 15 stores it but for the form its
    // document types are compiled in (form 1, which holds their permissions): with that form at
    // 0, the bytes are protocol version 15's. The contracts below name their integer types,
    // which protocol version 15 does not read
    let mut compiled_form_0 = platform_version.clone();
    compiled_form_0
        .dpp
        .contract_versions
        .contract_storage_document_type_version = 0;
    let mut stored_as_at_15 = 0;
    for system_contract in SystemDataContract::ALL {
        let Ok(contract) = load_system_data_contract(system_contract, version_15) else {
            continue;
        };
        let bytes = contract
            .serialize_to_storage_bytes(platform_version)
            .unwrap_or_else(|error| panic!("{system_contract:?} is not stored: {error}"));
        assert_eq!(bytes[0], 2, "{system_contract:?}");
        let read_back = loaded_from_storage(&bytes, platform_version)
            .unwrap_or_else(|error| panic!("{system_contract:?} is not read back: {error}"));
        assert_eq!(read_back, contract, "{system_contract:?}");
        assert_eq!(
            contract
                .serialize_to_storage_bytes(&compiled_form_0)
                .unwrap_or_else(|error| panic!("{system_contract:?} is not stored: {error}")),
            contract
                .serialize_to_storage_bytes(version_15)
                .unwrap_or_else(|error| panic!("{system_contract:?} is not stored at 15: {error}")),
            "{system_contract:?} is not stored as protocol version 15 stores it"
        );
        stored_as_at_15 += 1;
    }
    assert!(stored_as_at_15 > 5, "{stored_as_at_15}");

    let mut held_as_schemas = 0;
    for (label, contract) in system_contracts() {
        let bytes = contract
            .serialize_to_storage_bytes(platform_version)
            .unwrap_or_else(|error| panic!("{label} is not stored: {error}"));
        if contract.is_held_as_definitions() {
            // A contract with no document type and no `$defs` holds no schema
            assert!(
                contract.document_types().is_empty() && contract.schema_defs().is_none(),
                "{label}"
            );
            assert_eq!(bytes[0], 3, "{label}");
            continue;
        }
        held_as_schemas += 1;

        // Held as schemas: stored with them, in the format protocol version 15 stores
        let before = write_backs();
        assert_eq!(bytes[0], 2, "{label}");
        let read_back = loaded_from_storage(&bytes, platform_version)
            .unwrap_or_else(|error| panic!("{label} is not read back: {error}"));
        assert_eq!(read_back, contract, "{label}");
        assert!(read_back.held_definitions().is_none(), "{label}");
        assert_eq!(
            read_back
                .serialize_to_storage_bytes(platform_version)
                .expect("expected the contract to store again"),
            bytes,
            "{label}"
        );
        assert_eq!(write_backs(), before, "{label}");

        // Held as definitions: stored as them
        let held_as_definitions = contract
            .holding_definitions(platform_version)
            .unwrap_or_else(|| panic!("{label} does not read as definitions"));
        let definition_bytes = held_as_definitions
            .serialize_to_storage_bytes(platform_version)
            .unwrap_or_else(|error| panic!("{label} is not stored as definitions: {error}"));
        assert_eq!(definition_bytes[0], 3, "{label}");
        let from_definitions = loaded_from_storage(&definition_bytes, platform_version)
            .unwrap_or_else(|error| panic!("{label} is not read back: {error}"));
        assert!(from_definitions.held_definitions().is_some(), "{label}");
        assert_eq!(from_definitions, held_as_definitions, "{label}");
        assert!(from_definitions
            .document_types()
            .keys()
            .eq(contract.document_types().keys()));
        for (name, document_type) in contract.document_types() {
            let stored_type = &from_definitions.document_types()[name];
            assert!(
                document_type.declares_the_same_as(stored_type, platform_version)
                    && stored_type.declares_the_same_as(document_type, platform_version),
                "{label} {name}"
            );
            // The two hold their declaration in different forms, and are not equal as held
            assert_ne!(document_type, stored_type, "{label} {name}");
        }
        assert!(
            contract.declares_the_same_as(&from_definitions, platform_version)
                && from_definitions.declares_the_same_as(&contract, platform_version),
            "{label}"
        );
        assert_ne!(contract, from_definitions, "{label}");
        assert_eq!(
            from_definitions
                .serialize_to_storage_bytes(platform_version)
                .expect("expected the contract to store again"),
            definition_bytes,
            "{label}"
        );
        assert!(!from_definitions.has_written_back_schema(), "{label}");
    }
    assert!(held_as_schemas >= 10, "{held_as_schemas}");
}

/// A contract of one document type `note` with `schema`, and `schema_defs`, held as schemas.
fn note_contract(seed: u8, schema: JsonValue, schema_defs: Option<JsonValue>) -> DataContract {
    written_contract(seed, vec![("note", schema)], schema_defs)
}

/// A `note` whose property keyword no definition holds: its schema reads as no definition.
fn note_with_an_unknown_keyword() -> DataContract {
    note_contract(
        50,
        json!({
            "type": "object",
            "properties": {
                "a": { "type": "string", "maxLength": 10, "position": 0, "notAKeyword": 1 }
            },
            "additionalProperties": false,
        }),
        None,
    )
}

/// A `note` with an index property declared `"desc"`, which no registration admits: its
/// schema reads as no definition.
fn note_with_a_descending_index_property() -> DataContract {
    note_contract(
        51,
        json!({
            "type": "object",
            "properties": {
                "a": { "type": "string", "maxLength": 10, "position": 0 }
            },
            "indices": [{ "name": "byA", "properties": [{ "a": "desc" }] }],
            "required": ["a"],
            "additionalProperties": false,
        }),
        None,
    )
}

/// A `note` whose property is declared through a `$ref` to a place inside a definition,
/// where the schema readers find a string with an `enum`.
fn note_with_a_ref_into_a_definition() -> DataContract {
    note_contract(
        52,
        json!({
            "type": "object",
            "properties": {
                "state": { "$ref": "#/$defs/wrapper/properties/inner", "position": 0 }
            },
            "additionalProperties": false,
        }),
        Some(json!({
            "wrapper": {
                "type": "object",
                "properties": {
                    "inner": {
                        "type": "string",
                        "enum": ["open", "closed"],
                        "maxLength": 10,
                        "position": 0
                    }
                },
                "additionalProperties": false
            }
        })),
    )
}

/// A contract held as schemas is stored with them whatever they read as: a schema that reads
/// as no definition (a property keyword no definition holds, an index property declared
/// `"desc"`) and a schema whose property is declared through a `$ref` to a place inside a
/// definition, which the typed readers do not read as the schema readers do. Each is stored
/// at the latest version in format version 2 with its schemas, as protocol version 15 stores
/// it but for the form its document types are compiled in, and read back it is the contract
/// stored. Reading a schema as a definition is no
/// part of storing a contract, and a schema that does not read is no error of the store.
#[test]
fn should_store_a_contract_held_as_schemas_with_its_schemas_whatever_they_read_as() {
    let platform_version = PlatformVersion::latest();
    let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
    for (case, contract, reads_as_definitions) in [
        (
            "a keyword no definition holds",
            note_with_an_unknown_keyword(),
            false,
        ),
        (
            "an index property declared desc",
            note_with_a_descending_index_property(),
            false,
        ),
        (
            "a $ref to a place inside a definition",
            note_with_a_ref_into_a_definition(),
            true,
        ),
    ] {
        assert!(!contract.is_held_as_definitions(), "{case}");
        assert_eq!(
            contract.holding_definitions(platform_version).is_some(),
            reads_as_definitions,
            "{case}"
        );
        assert_eq!(
            DataContractInSerializationFormat::try_from_data_contract_with_definitions(
                &contract,
                platform_version,
            )
            .is_ok(),
            reads_as_definitions,
            "{case}"
        );

        let before = write_backs();
        let bytes = contract
            .serialize_to_storage_bytes(platform_version)
            .unwrap_or_else(|error| panic!("{case} is not stored: {error}"));
        let (format, _) = bincode::decode_from_slice::<DataContractInSerializationFormat, _>(
            &bytes,
            PLATFORM_BINCODE_CONFIG,
        )
        .unwrap_or_else(|error| panic!("{case} does not decode: {error}"));
        assert!(
            matches!(format, DataContractInSerializationFormat::V2(_)),
            "{case} is not stored in format version 2"
        );
        assert_eq!(bytes[0], 2, "{case}");
        // With the schemas it holds, as they are
        assert_eq!(
            format.document_schemas(),
            &contract
                .document_schemas()
                .into_iter()
                .map(|(name, schema)| (name, schema.clone()))
                .collect::<BTreeMap<_, _>>(),
            "{case}"
        );
        assert_eq!(format.schema_defs(), contract.schema_defs(), "{case}");
        // As protocol version 15 stores it, but for the form its document types are compiled
        // in
        let mut compiled_form_0 = platform_version.clone();
        compiled_form_0
            .dpp
            .contract_versions
            .contract_storage_document_type_version = 0;
        assert_eq!(
            contract
                .serialize_to_storage_bytes(&compiled_form_0)
                .unwrap_or_else(|error| panic!("{case} is not stored: {error}")),
            contract
                .serialize_to_storage_bytes(version_15)
                .unwrap_or_else(|error| panic!("{case} is not stored at 15: {error}")),
            "{case} is not stored as protocol version 15 stores it"
        );

        let read_back = loaded_from_storage(&bytes, platform_version)
            .unwrap_or_else(|error| panic!("{case} is not read back: {error}"));
        assert_eq!(read_back, contract, "{case}");
        assert!(!read_back.is_held_as_definitions(), "{case}");
        assert_eq!(
            read_back
                .serialize_to_storage_bytes(platform_version)
                .expect("expected the contract to store again"),
            bytes,
            "{case}"
        );
        assert_eq!(write_backs(), before, "{case} wrote a schema back");
    }
}

/// A contract held as definitions is stored in the format a transition carries it in: the
/// stored bytes decode as a transition's contract, format version 3, which transitions carry
/// from protocol version 16 and never before. The same contract stored with its schemas is in
/// format version 2, which a transition refuses at its tag.
#[test]
fn should_store_definitions_in_the_format_a_transition_carries_them_in() {
    let (label, contract) = system_contracts().remove(0);
    let (_, stored) = stored(&label, &contract);
    assert_eq!(stored.bytes[0], 3);
    let (carried, consumed) = bincode::decode_from_slice::<TransitionContractFormat, _>(
        &stored.bytes,
        PLATFORM_BINCODE_CONFIG,
    )
    .expect("expected the stored definitions to decode as a transition's contract");
    assert_eq!(consumed, stored.bytes.len());
    let (format, _) = bincode::decode_from_slice::<DataContractInSerializationFormat, _>(
        &stored.bytes,
        PLATFORM_BINCODE_CONFIG,
    )
    .expect("expected the stored contract to decode");
    assert_eq!(DataContractInSerializationFormat::from(carried), format);
    assert!(matches!(
        format,
        DataContractInSerializationFormat::V3(DataContractInSerializationFormatV3 { .. })
    ));
    for version in PLATFORM_VERSIONS {
        assert_eq!(
            format.is_carried_by_a_transition_at(version.protocol_version),
            version.protocol_version >= 16,
            "protocol version {}",
            version.protocol_version
        );
    }
    let json = serde_json::to_value(&format).expect("expected the stored form as JSON");
    assert_eq!(json["$formatVersion"], "3");

    // Stored with its schemas, it is in the stored format, which no transition carries
    assert_eq!(stored.schema_bytes[0], 2);
    assert!(matches!(
        bincode::decode_from_slice::<TransitionContractFormat, _>(
            &stored.schema_bytes,
            PLATFORM_BINCODE_CONFIG,
        ),
        Err(bincode::error::DecodeError::UnexpectedVariant { found: 2, .. })
    ));
}

/// From protocol version 16 the compiled size cap holds a contract stored as its definitions
/// to the bytes it is stored as plus the bytes its compiled document types encode to, as the
/// map by name a contract stored compiled holds beside its base. For every contract that
/// number is measured once, by the function validation and Drive both read
/// (`serialize_to_storage_bytes_with_capped_sizes`), and it is what the size check charges.
/// The compiled types are stored nowhere, and no held definition is asked for its schema to
/// measure them (`write_backs` counts the schemas written back for a holder). The
/// same contract held as schemas is measured as protocol version 15 measures it: the length of
/// the bytes stored, which hold the same compiled types.
#[test]
fn should_measure_every_contract_stored_as_definitions_with_its_compiled_document_types() {
    let platform_version = PlatformVersion::latest();
    let mut contracts = 0;
    for (label, contract) in every_contract() {
        let (_, stored) = stored(&label, &contract);
        let before = write_backs();
        let measured = stored
            .from_definitions
            .serialize_to_storage_bytes_with_capped_sizes(platform_version)
            .unwrap_or_else(|error| panic!("{label} is not measured: {error}"));
        let mut operations = vec![];
        let result = stored
            .from_definitions
            .validate_compiled_size(&mut operations, platform_version)
            .unwrap_or_else(|error| panic!("{label} is not validated: {error}"));
        assert_eq!(
            write_backs(),
            before,
            "{label} was asked for a schema to be measured"
        );
        assert!(!stored.from_definitions.has_written_back_schema());

        let compiled_types = compiled(&stored.from_definitions);
        let compiled_types_size = bincode::encode_to_vec(&compiled_types, PLATFORM_BINCODE_CONFIG)
            .expect("expected the compiled document types to encode")
            .len();
        // The stored bytes are the definitions alone, and the carried size is theirs
        assert_eq!(measured.bytes, stored.bytes, "{label}");
        assert_eq!(measured.bytes[0], 3, "{label}");
        assert_eq!(measured.carried_size, stored.bytes.len(), "{label}");
        // The compiled size is the stored bytes with the compiled document types
        assert_eq!(
            measured.compiled_size,
            stored.bytes.len() + compiled_types_size,
            "{label}"
        );
        assert_eq!(
            operations,
            vec![ProtocolValidationOperation::ContractCompiledSizeValidation(
                measured.compiled_size as u64
            )],
            "{label}"
        );
        assert!(result.is_valid(), "{label}: {:?}", result.errors);

        // Held as schemas the same contract is stored with those compiled types, and the
        // compiled size is the length of what is stored: the stored definitions give way
        // to the schemas, and the compiled types are the same bytes
        if !stored.from_schemas.is_held_as_definitions() {
            let with_schemas = stored
                .from_schemas
                .serialize_to_storage_bytes_with_capped_sizes(platform_version)
                .unwrap_or_else(|error| panic!("{label} is not measured: {error}"));
            assert_eq!(with_schemas.bytes, stored.schema_bytes, "{label}");
            assert_eq!(
                with_schemas.compiled_size,
                stored.schema_bytes.len(),
                "{label}"
            );
            assert_eq!(
                with_schemas.compiled_size - with_schemas.carried_size,
                compiled_types_size,
                "{label}"
            );
        }
        contracts += 1;
    }
    assert_eq!(contracts, CORPUS_CONTRACTS + 12 + 2);
}

/// Contracts written for the floor of a compiled document type: objects nested in objects,
/// names of one byte and of 300, which take three bytes to write their length, typed arrays
/// with the values they allow, strings with every bound, a byte array and a reference.
fn floor_contracts() -> Vec<(String, DataContract)> {
    let long_name = "n".repeat(300);
    let mut nested = json!({
        "type": "object",
        "properties": {
            "a": { "type": "i64", "position": 0 },
            "list": {
                "type": "array",
                "items": { "type": "string", "maxLength": 8, "enum": ["one", "two", "three"] },
                "minItems": 0,
                "maxItems": 12,
                "uniqueItems": true,
                "position": 1
            },
            "text": { "type": "string", "minLength": 1, "maxLength": 300, "position": 2 },
            "bytes": { "type": "array", "byteArray": true, "minItems": 1, "maxItems": 64, "position": 3 },
            "who": identifier(4, None),
            "inner": {
                "type": "object",
                "properties": {
                    "b": { "type": "boolean", "position": 0 },
                    "innermost": {
                        "type": "object",
                        "properties": {
                            "c": { "type": "number", "position": 0 },
                            "shared": { "$ref": "#/$defs/shared", "position": 1 }
                        },
                        "additionalProperties": false,
                        "position": 1
                    }
                },
                "additionalProperties": false,
                "position": 5
            }
        },
        "additionalProperties": false,
    });
    nested["properties"][long_name.as_str()] = json!({ "type": "i64", "position": 6 });
    let shared = json!({
        "shared": {
            "type": "object",
            "properties": {
                "x": { "type": "i64", "position": 0 },
                "y": { "type": "string", "maxLength": 4, "position": 1 }
            },
            "additionalProperties": false
        }
    });
    vec![(
        "written nested".to_string(),
        written_contract(
            42,
            vec![("nested", nested.clone()), ("again", nested)],
            Some(shared),
        ),
    )]
}

/// A reader of a stored contract's bytes that nothing has authenticated bounds the build by a
/// floor of what each document type compiles to, since it cannot compile them. The floor is
/// a lower bound: for every document type of every contract it is no more than the bytes the
/// type compiles to, so the sum over a contract is no more than its compiled document types,
/// which registration and Drive hold, with its stored bytes, to the compiled size cap. So the
/// bound refuses no contract a node stored, and the bounded build builds each of them to the
/// contract the node holds, which holds no schema written back.
#[test]
fn should_never_bound_the_build_of_a_stored_contract_past_what_it_compiles_to() {
    let platform_version = PlatformVersion::latest();
    let mut document_types = 0;
    let mut with_a_floor = 0;
    for (label, contract) in every_contract().into_iter().chain(floor_contracts()) {
        let (_, stored) = stored(&label, &contract);
        let compiled_types = compiled(&stored.from_definitions);
        let mut floor_of_the_contract = 0u64;
        for (name, document_type) in stored.from_definitions.document_types() {
            let floor = DocumentTypeInSerializationFormat::compiled_size_floor(
                document_type.as_ref(),
                platform_version,
            )
            .unwrap_or_else(|error| panic!("{label} {name} has no floor: {error}"));
            let compiled_size =
                bincode::encode_to_vec(&compiled_types[name], PLATFORM_BINCODE_CONFIG)
                    .expect("expected the compiled document type to encode")
                    .len() as u64;
            assert!(
                floor <= compiled_size,
                "{label} {name}: a floor of {floor} bytes, compiled to {compiled_size}"
            );
            // The floor counts every property, so it is nothing only for a type of none
            assert_eq!(
                floor == 0,
                document_type.properties().is_empty(),
                "{label} {name}"
            );
            floor_of_the_contract += floor;
            document_types += 1;
            with_a_floor += usize::from(floor > 0);
        }
        let measured = stored
            .from_definitions
            .serialize_to_storage_bytes_with_capped_sizes(platform_version)
            .unwrap_or_else(|error| panic!("{label} is not measured: {error}"));
        assert!(
            floor_of_the_contract <= (measured.compiled_size - measured.bytes.len()) as u64,
            "{label}"
        );

        // Built from its stored bytes under the bound, it is the contract the node holds
        let (format, _) = bincode::decode_from_slice::<DataContractInSerializationFormat, _>(
            &stored.bytes,
            PLATFORM_BINCODE_CONFIG,
        )
        .unwrap_or_else(|error| panic!("{label} does not decode: {error}"));
        let before = write_backs();
        let built = DataContract::try_from_unauthenticated_stored_format(format, platform_version)
            .unwrap_or_else(|error| panic!("{label} is refused by the bounded build: {error}"));
        assert_eq!(write_backs(), before, "{label} was asked for a schema");
        assert_eq!(built, stored.built, "{label}");
        assert!(!built.has_written_back_schema(), "{label}");
    }
    assert!(document_types > CORPUS_CONTRACTS && with_a_floor > CORPUS_CONTRACTS / 2);
}

/// A contract held as schemas is stored in the format the storage selector names through
/// selector 2, and in format version 2 from the selector that stores definitions: at every
/// protocol version as before contracts were stored as definitions. Only a version whose
/// selector is 3 stores a contract held as definitions as them.
#[test]
fn should_store_as_definitions_only_from_the_protocol_version_that_selects_it() {
    let (label, contract) = written_contracts().remove(0);
    let (_, stored) = stored(&label, &contract);
    assert!(stored.built.is_held_as_definitions());
    assert!(!stored.from_schemas.is_held_as_definitions());
    let mut storing_definitions = 0;
    for version in PLATFORM_VERSIONS {
        let selector = version
            .dpp
            .contract_versions
            .contract_storage_serialization_version;
        let Ok(with_schemas) = stored.from_schemas.serialize_to_storage_bytes(version) else {
            // A config the version does not admit
            assert!(version.protocol_version < 14);
            continue;
        };
        assert_eq!(
            u16::from(with_schemas[0]),
            selector.min(2),
            "protocol version {}",
            version.protocol_version
        );
        // Held as schemas, the contract is measured as it always was: the size the compiled
        // cap holds is the length of the bytes stored, at every protocol version, and the
        // carried size is theirs too until contracts are stored compiled
        let measured = stored
            .from_schemas
            .serialize_to_storage_bytes_with_capped_sizes(version)
            .unwrap_or_else(|error| panic!("{label} is not measured: {error}"));
        assert_eq!(measured.bytes, with_schemas);
        assert_eq!(
            measured.compiled_size,
            with_schemas.len(),
            "protocol version {}",
            version.protocol_version
        );
        if selector < 2 {
            assert_eq!(measured.carried_size, with_schemas.len());
        } else {
            assert!(measured.carried_size < with_schemas.len());
        }
        if selector < 3 {
            continue;
        }
        storing_definitions += 1;
        assert_eq!(selector, 3);
        assert!(version.protocol_version >= 16);
        // Held as definitions it is stored as them alone, and measured with the document
        // types they compile to
        let measured = stored
            .built
            .serialize_to_storage_bytes_with_capped_sizes(version)
            .unwrap_or_else(|error| panic!("{label} is not stored: {error}"));
        assert_eq!(measured.bytes[0], 3);
        assert_eq!(measured.carried_size, measured.bytes.len());
        assert!(measured.compiled_size > measured.bytes.len());
    }
    assert!(storing_definitions >= 1);
}

/// A contract held as definitions equals another when what the two declare is the same,
/// whether or not either was asked for its schemas, and differs from one whose definitions
/// differ.
#[test]
fn should_compare_contracts_held_as_definitions_by_what_they_declare() {
    let (label, contract) = written_contracts().remove(0);
    let (_, stored) = stored(&label, &contract);
    let asked = stored.from_definitions.clone();
    assert!(!asked.document_schemas().is_empty() && asked.schema_defs().is_some());
    assert!(asked.has_written_back_schema());
    assert!(!stored.from_definitions.has_written_back_schema());
    assert_eq!(asked, stored.from_definitions);
    assert_eq!(asked.clone(), stored.from_definitions);

    // The same contract with one keyword of one property changed
    let mut schemas: BTreeMap<String, Value> = asked
        .document_schemas()
        .into_iter()
        .map(|(name, schema)| (name, schema.clone()))
        .collect();
    let mut poll: JsonValue = schemas["poll"]
        .clone()
        .try_into()
        .expect("expected a JSON schema");
    poll["properties"]["question"]["maxLength"] = json!(511);
    schemas.insert("poll".to_string(), Value::from(poll));
    let mut changed = stored.from_schemas.clone();
    changed
        .set_document_schemas(
            schemas,
            stored.from_schemas.schema_defs().cloned(),
            false,
            &mut vec![],
            PlatformVersion::latest(),
        )
        .expect("expected the changed schemas to load");
    let (_, changed) = self::stored("changed", &changed);
    assert_ne!(changed.from_definitions, stored.from_definitions);
    assert_ne!(
        changed.from_definitions.document_types()["poll"],
        stored.from_definitions.document_types()["poll"]
    );
    assert_eq!(
        changed.from_definitions.document_types()["vote"],
        stored.from_definitions.document_types()["vote"]
    );
}
