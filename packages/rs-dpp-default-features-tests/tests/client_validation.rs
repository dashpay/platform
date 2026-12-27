//! What dpp's `validation` does in a build without `legacy-schema-validation`, as an SDK builds
//! it: the schema checks of protocol versions 1 to 14, which held a schema and a document to
//! JSON Schema, are left out. Such a build gives no verdict there, on a contract built under
//! full validation or on a document, and says so with `ProtocolError::NotSupported` rather
//! than pass what it did not check. It still loads a system contract at those versions, and
//! checks a contract and a document as a node does from protocol version 15.

use dpp::dashcore::Network;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
use dpp::data_contract::document_type::property_constraints::DocumentSystemValues;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::data_contract::validate_document::DataContractDocumentValidationMethodsV0;
use dpp::data_contract::{full_validation_is_built_in, DataContract, DataContractFactory};
use dpp::platform_value::{platform_value, Identifier, Value};
use dpp::serialization::{
    PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted,
    PlatformSerializableWithPlatformVersion,
};
use dpp::state_transition::data_contract_create_transition::DataContractCreateTransitionV0;
use dpp::state_transition::{StateTransition, StateTransitionBaseStructureValidation};
use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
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

/// The last protocol version that held a schema and a document to JSON Schema.
const LAST_JSON_SCHEMA_VERSION: ProtocolVersion = 14;

const NOTE: &str = "note";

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

/// A schema the document meta-schema of every protocol version refuses, for a bound that is
/// no number, and the document type parser reads without it.
fn note_with_a_bound_no_schema_check_admits() -> Value {
    let mut note = note();
    note.set_value("minProperties", Value::Text("one".to_string()))
        .expect("a schema is a map");
    note
}

fn version(protocol_version: ProtocolVersion) -> &'static PlatformVersion {
    PlatformVersion::get(protocol_version).expect("a protocol version")
}

/// The contract holding `note` as its one document type, built at `protocol_version` from
/// the form a contract is carried in, under full validation or without it.
fn contract_at(
    note: Value,
    full_validation: bool,
    protocol_version: ProtocolVersion,
) -> Result<DataContract, Box<ProtocolError>> {
    DataContract::from_value(
        platform_value!({
            "$formatVersion": "0",
            "id": Identifier::new([7; 32]),
            "ownerId": Identifier::new([8; 32]),
            "version": 1u32,
            "documentSchemas": { NOTE: note },
        }),
        full_validation,
        version(protocol_version),
    )
    .map_err(Box::new)
}

fn check(
    contract: &DataContract,
    properties: Value,
    protocol_version: ProtocolVersion,
) -> Result<bool, Box<ProtocolError>> {
    contract
        .validate_document_properties(
            NOTE,
            properties,
            &DocumentSystemValues::default(),
            version(protocol_version),
        )
        .map(|result| result.is_valid())
        .map_err(Box::new)
}

/// The id of the contract holding [`note`] that the contract factory builds at
/// `protocol_version`: it builds under full validation.
fn id_of_the_contract_the_factory_builds(
    protocol_version: ProtocolVersion,
) -> Result<Identifier, Box<ProtocolError>> {
    let factory = DataContractFactory::new(protocol_version).map_err(Box::new)?;
    factory
        .create_with_value_config(
            Identifier::new([8; 32]),
            1,
            platform_value!({ NOTE: note() }),
            None,
            None,
        )
        .map(|created| created.data_contract_owned().id())
        .map_err(Box::new)
}

fn is_not_supported<T>(result: &Result<T, Box<ProtocolError>>) -> bool {
    matches!(result, Err(error) if matches!(**error, ProtocolError::NotSupported(_)))
}

#[test]
fn should_give_no_verdict_on_a_document_through_protocol_version_14() {
    for protocol_version in 1..=LAST_JSON_SCHEMA_VERSION {
        let contract = contract_at(note(), false, protocol_version)
            .unwrap_or_else(|error| panic!("protocol version {protocol_version}: {error}"));
        for properties in [
            platform_value!({ "message": "hello" }),
            platform_value!({ "message": "longer than sixteen characters" }),
            platform_value!({}),
        ] {
            let verdict = check(&contract, properties, protocol_version);
            assert!(
                is_not_supported(&verdict),
                "protocol version {protocol_version}: {verdict:?}"
            );
        }
    }
}

#[test]
fn should_check_a_document_from_protocol_version_15() {
    for protocol_version in LAST_JSON_SCHEMA_VERSION + 1..=LATEST_VERSION {
        let contract = contract_at(note(), true, protocol_version)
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

/// A schema whose `$ref` names no definition: the checks of protocol versions 1 to 14 that
/// read a schema before it is held to JSON Schema refuse it.
fn note_referring_to_no_definition() -> Value {
    let mut note = note();
    note.set_value(
        "properties",
        platform_value!({ "message": { "$ref": "#/$defs/missing", "position": 0 } }),
    )
    .expect("a schema is a map");
    note
}

/// Full validation is refused whatever the schema, before any check of it runs: a schema
/// nothing checked is not handed back as checked, and a schema the earlier checks of those
/// versions would refuse is refused as not supported, not with their verdict. Without full
/// validation the same schemas build, as a contract read from the network does, except the
/// one whose `$ref` names nothing, which no build reads.
#[test]
fn should_refuse_full_validation_of_a_contract_through_protocol_version_14() {
    for protocol_version in 1..=LAST_JSON_SCHEMA_VERSION {
        let checked = contract_at(note_referring_to_no_definition(), true, protocol_version);
        assert!(
            is_not_supported(&checked),
            "protocol version {protocol_version}: {:?}",
            checked.map(|contract| contract.id())
        );
        for schema in [note(), note_with_a_bound_no_schema_check_admits()] {
            let checked = contract_at(schema.clone(), true, protocol_version);
            assert!(
                is_not_supported(&checked),
                "protocol version {protocol_version}: {:?}",
                checked.map(|contract| contract.id())
            );
            let unchecked = contract_at(schema, false, protocol_version);
            assert!(
                unchecked.is_ok(),
                "protocol version {protocol_version}: {:?}",
                unchecked.err()
            );
        }
        let through_the_factory = id_of_the_contract_the_factory_builds(protocol_version);
        assert!(
            is_not_supported(&through_the_factory),
            "protocol version {protocol_version}: {through_the_factory:?}"
        );
    }
}

#[test]
fn should_check_a_schema_under_full_validation_from_protocol_version_15() {
    for protocol_version in LAST_JSON_SCHEMA_VERSION + 1..=LATEST_VERSION {
        let admitted = contract_at(note(), true, protocol_version);
        assert!(
            admitted.is_ok(),
            "protocol version {protocol_version}: {:?}",
            admitted.err()
        );
        let refused = contract_at(
            note_with_a_bound_no_schema_check_admits(),
            true,
            protocol_version,
        );
        assert!(
            matches!(&refused, Err(error) if matches!(**error, ProtocolError::ConsensusError(_))),
            "protocol version {protocol_version}: {:?}",
            refused.map(|contract| contract.id())
        );
    }
}

/// What a caller that loads a contract it already trusts passes as `full_validation`: whether
/// this build makes the full validation of a contract at a protocol version.
#[test]
fn should_say_which_protocol_versions_it_validates_a_contract_at() {
    for protocol_version in 1..=LATEST_VERSION {
        assert_eq!(
            full_validation_is_built_in(version(protocol_version)),
            protocol_version > LAST_JSON_SCHEMA_VERSION,
            "protocol version {protocol_version}"
        );
    }
}

/// The bytes of a contract a node stored or answered with are reopened under the rules of
/// registration. Through protocol version 14 this build has none for a contract's schemas, and
/// both readers refuse such a contract as not supported: it is not built there without the
/// rules that bound what it is built into.
#[test]
fn should_reopen_a_stored_contract_only_where_it_validates_one() {
    for protocol_version in 1..=LATEST_VERSION {
        let platform_version = version(protocol_version);
        let contract = contract_at(note(), false, protocol_version)
            .unwrap_or_else(|error| panic!("protocol version {protocol_version}: {error}"));
        let bytes = contract
            .serialize_to_bytes_with_platform_version(platform_version)
            .unwrap_or_else(|error| panic!("protocol version {protocol_version}: {error}"));

        let reopened = DataContract::reopen_untrusted(&bytes, platform_version).map_err(Box::new);
        let validated =
            DataContract::versioned_deserialize_untrusted(&bytes, true, platform_version)
                .map_err(Box::new);
        for read in [reopened, validated] {
            if protocol_version <= LAST_JSON_SCHEMA_VERSION {
                assert!(
                    is_not_supported(&read),
                    "protocol version {protocol_version}: {:?}",
                    read.map(|contract| contract.id())
                );
            } else {
                assert!(
                    matches!(&read, Ok(read) if read.id() == contract.id()),
                    "protocol version {protocol_version}: {:?}",
                    read.map(|contract| contract.id())
                );
            }
        }
    }
}

/// A system contract's source is dpp's own: a client loads one at every protocol version,
/// without the full validation this build cannot make through protocol version 14.
#[test]
fn should_load_the_system_contracts_at_every_protocol_version() {
    for protocol_version in 1..=LATEST_VERSION {
        for system_contract in [SystemDataContract::DPNS, SystemDataContract::Dashpay] {
            let loaded = load_system_data_contract(system_contract, version(protocol_version));
            assert!(
                loaded.is_ok(),
                "{system_contract:?} at protocol version {protocol_version}: {:?}",
                loaded.err()
            );
        }
    }
}

#[test]
fn should_validate_contract_create_base_structure_at_protocol_version_15() {
    let platform_version = version(15);
    // The format 0 fixture holds a generation 0 config. Registration at 15 requires generation 1.
    let mut contract = contract_at(note(), true, 15).unwrap();
    contract.rebuild_at(platform_version).unwrap();
    let data_contract = DataContractInSerializationFormat::try_from_data_contract_for_transition(
        &contract,
        platform_version,
    )
    .unwrap();
    let transition = StateTransition::DataContractCreate(
        DataContractCreateTransitionV0 {
            data_contract,
            identity_nonce: 1,
            user_fee_increase: 0,
            signature_public_key_id: 0,
            signature: Default::default(),
        }
        .into(),
    );
    let result = transition
        .validate_base_structure(Network::Mainnet, platform_version)
        .unwrap();
    assert!(result.is_valid(), "{:?}", result.errors);
}
