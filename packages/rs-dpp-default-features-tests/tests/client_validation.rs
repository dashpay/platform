//! What dpp's `validation` does in a build without `legacy-schema-validation`, as an SDK builds
//! it: the schema checks of protocol versions 1 to 14, which held a schema and a document to
//! JSON Schema, are left out. Such a build gives no verdict on a document at those versions,
//! builds a contract there without those checks, and checks both as a node does from protocol
//! version 15.

use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::property_constraints::DocumentSystemValues;
use dpp::data_contract::validate_document::DataContractDocumentValidationMethodsV0;
use dpp::data_contract::{DataContract, DataContractFactory};
use dpp::platform_value::{platform_value, Identifier, Value};
use dpp::version::{PlatformVersion, ProtocolVersion, LATEST_VERSION};
use dpp::ProtocolError;

// Every assertion below is about the build with `validation` and without
// `legacy-schema-validation`. Cargo turns a feature on whenever another crate in the same build
// asks for it, as the node's crates ask for the second, so this refuses to compile then.
const _: () = assert!(
    dpp::BUILT_WITH_VALIDATION && !dpp::BUILT_WITH_LEGACY_SCHEMA_VALIDATION,
    "dpp is not built as a client builds it here: run these tests alone, `cargo test -p \
     dpp-default-features-tests --features client-validation --test client_validation`"
);

/// The last protocol version that held a document to its type's schema as JSON Schema.
const LAST_JSON_SCHEMA_VERSION: ProtocolVersion = 14;

const NOTE: &str = "note";

fn note_schemas(note: Value) -> Value {
    platform_value!({ NOTE: note })
}

/// A document type every protocol version admits: one bounded string.
fn note() -> Value {
    platform_value!({
        "type": "object",
        "properties": {
            "message": { "type": "string", "maxLength": 16, "position": 0 },
        },
        "required": ["message"],
        "additionalProperties": false,
    })
}

/// The contract of `schemas`, built under full validation at `protocol_version`.
fn contract_at(
    schemas: Value,
    protocol_version: ProtocolVersion,
) -> Result<DataContract, Box<ProtocolError>> {
    let factory = DataContractFactory::new(protocol_version).map_err(Box::new)?;
    factory
        .create_with_value_config(Identifier::new([7; 32]), 1, schemas, None, None)
        .map(|created| created.data_contract_owned())
        .map_err(Box::new)
}

fn check(
    contract: &DataContract,
    properties: Value,
    protocol_version: ProtocolVersion,
) -> Result<bool, Box<ProtocolError>> {
    let platform_version = PlatformVersion::get(protocol_version).expect("a protocol version");
    contract
        .validate_document_properties(
            NOTE,
            properties,
            &DocumentSystemValues::default(),
            platform_version,
        )
        .map(|result| result.is_valid())
        .map_err(Box::new)
}

#[test]
fn should_give_no_verdict_on_a_document_through_protocol_version_14() {
    for protocol_version in 1..=LAST_JSON_SCHEMA_VERSION {
        let contract = contract_at(note_schemas(note()), protocol_version)
            .unwrap_or_else(|error| panic!("protocol version {protocol_version}: {error}"));
        for properties in [
            platform_value!({ "message": "hello" }),
            platform_value!({ "message": "longer than sixteen characters" }),
            platform_value!({}),
        ] {
            let verdict = check(&contract, properties, protocol_version);
            assert!(
                matches!(&verdict, Err(error) if matches!(**error, ProtocolError::NotSupported(_))),
                "protocol version {protocol_version}: {verdict:?}"
            );
        }
    }
}

#[test]
fn should_check_a_document_from_protocol_version_15() {
    for protocol_version in LAST_JSON_SCHEMA_VERSION + 1..=LATEST_VERSION {
        let contract = contract_at(note_schemas(note()), protocol_version)
            .unwrap_or_else(|error| panic!("protocol version {protocol_version}: {error}"));
        for (properties, valid) in [
            (platform_value!({ "message": "hello" }), true),
            (
                platform_value!({ "message": "longer than sixteen characters" }),
                false,
            ),
            (platform_value!({}), false),
        ] {
            let verdict = check(&contract, properties.clone(), protocol_version);
            assert!(
                matches!(verdict, Ok(is_valid) if is_valid == valid),
                "protocol version {protocol_version}, {properties}: {verdict:?}"
            );
        }
    }
}

/// A schema the document meta-schema of every protocol version refuses, for a bound that is
/// no number, and the document type parser reads without it.
fn note_with_a_bound_no_schema_check_admits() -> Value {
    let mut note = note();
    note.set_value("minProperties", Value::Text("one".to_string()))
        .expect("a schema is a map");
    note
}

#[test]
fn should_build_a_contract_without_the_json_schema_checks_through_protocol_version_14() {
    for protocol_version in 1..=LAST_JSON_SCHEMA_VERSION {
        let built = contract_at(
            note_schemas(note_with_a_bound_no_schema_check_admits()),
            protocol_version,
        );
        assert!(
            built.is_ok(),
            "protocol version {protocol_version}: {:?}",
            built.err()
        );
    }
}

#[test]
fn should_check_a_schema_under_full_validation_from_protocol_version_15() {
    for protocol_version in LAST_JSON_SCHEMA_VERSION + 1..=LATEST_VERSION {
        let built = contract_at(
            note_schemas(note_with_a_bound_no_schema_check_admits()),
            protocol_version,
        );
        assert!(
            matches!(&built, Err(error) if matches!(**error, ProtocolError::ConsensusError(_))),
            "protocol version {protocol_version}: {:?}",
            built.map(|contract| contract.id())
        );
    }
}
