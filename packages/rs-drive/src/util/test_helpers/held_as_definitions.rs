//! For tests: a contract held as typed definitions.
//!
//! A contract a fixture builds, or a system contract built from its JSON, holds JSON schemas,
//! and from protocol version 16 Drive stores a contract in the form it is held in: one held as
//! schemas in format version 2, one held as typed definitions in format version 3. A test of
//! what Drive does with a contract registered or updated from protocol version 16 needs it
//! held as definitions.

use dpp::data_contract::document_type::definition::{DocumentTypeDefinition, SchemaDefinitions};
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::data_contract::DataContract;
use dpp::platform_value::{platform_value, Value};
use dpp::tests::fixtures::get_data_contract_fixture;
use dpp::version::PlatformVersion;

/// `contract` held as the typed definitions its schemas read as: built from its format version
/// 3, as a node builds the contract a transition of protocol version 16 carries, here without
/// validation. A definition names the type each integer property is stored as, which the
/// schemas of a fixture leave to their bounds (`"type": "integer"`), as every protocol version
/// below 16 reads them: the types are named first, as a client names those of a contract
/// written before (`DataContract::naming_integer_types`). Panics when a schema of the contract
/// reads as no definition.
pub(crate) fn held_as_definitions(
    contract: &DataContract,
    platform_version: &PlatformVersion,
) -> DataContract {
    let contract = &contract
        .naming_integer_types(platform_version)
        .expect("expected the contract to name its integer types");
    let format = DataContractInSerializationFormat::try_from_data_contract_with_definitions(
        contract,
        platform_version,
    )
    .expect("expected the contract's schemas to read as definitions");
    let held =
        DataContract::try_from_platform_versioned(format, false, &mut vec![], platform_version)
            .expect("expected the contract to build from its definitions");
    assert!(held.is_held_as_definitions());
    held
}

/// An object of `count` integers, each naming the type it is stored as, as a definition
/// does.
pub(crate) fn object_of_integers(count: usize) -> Value {
    platform_value!({
        "type": "object",
        "properties": Value::Map(
            (0..count)
                .map(|position| {
                    (
                        Value::Text(format!("m{position}")),
                        platform_value!({ "type": "i64", "position": position as u64 }),
                    )
                })
                .collect(),
        ),
        "additionalProperties": false,
    })
}

/// An object of `objects` objects of `integers` integers each.
pub(crate) fn object_of_objects_of_integers(objects: usize, integers: usize) -> Value {
    platform_value!({
        "type": "object",
        "properties": Value::Map(
            (0..objects)
                .map(|position| {
                    let mut object = object_of_integers(integers);
                    object
                        .insert("position".to_string(), Value::U64(position as u64))
                        .expect("expected an object to take a position");
                    (Value::Text(format!("m{position}")), object)
                })
                .collect(),
        ),
        "additionalProperties": false,
    })
}

/// The fixture contract as a node stores one held as definitions (format version 3), with
/// `types` document types in place of its own, each holding one property: a `$ref` to
/// `shared`, the one definition of the contract's `$defs`. The definition is stored once and
/// built into every document type, so the contract builds to about `types` times what it
/// stores of it.
pub(crate) fn stored_definitions_referring_to_shared(
    types: usize,
    shared: Value,
    platform_version: &PlatformVersion,
) -> DataContractInSerializationFormat {
    let fixture =
        get_data_contract_fixture(None, 0, platform_version.protocol_version).data_contract_owned();
    let mut format = DataContractInSerializationFormat::try_from_data_contract_for_storage(
        &held_as_definitions(&fixture, platform_version),
        platform_version,
    )
    .expect("expected the fixture as it is stored");
    let DataContractInSerializationFormat::V3(v3) = &mut format else {
        panic!("expected a contract held as definitions to be stored as them");
    };
    v3.definitions = Some(
        SchemaDefinitions::try_from_schema_defs(
            &[("shared".to_string(), shared)].into_iter().collect(),
            platform_version,
        )
        .expect("expected the shared definition to read as one"),
    );
    let referring = DocumentTypeDefinition::try_from_schema(
        &platform_value!({
            "type": "object",
            "properties": { "p": { "$ref": "#/$defs/shared", "position": 0 } },
            "additionalProperties": false,
        }),
        platform_version,
    )
    .expect("expected the schema to read as a definition");
    v3.document_definitions = (0..types)
        .map(|index| (format!("t{index}"), referring.clone()))
        .collect();
    format
}
