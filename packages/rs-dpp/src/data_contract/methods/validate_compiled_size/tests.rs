//! Both generations of `DataContract::validate_compiled_size`.

use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
use crate::prelude::DataContract;
#[cfg(feature = "json-conversion")]
use crate::serialization::PlatformSerializableWithPlatformVersion;
use crate::tests::fixtures::get_data_contract_fixture;
use crate::validation::operations::ProtocolValidationOperation;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_serialization::PLATFORM_BINCODE_CONFIG;

fn fixture_contract() -> DataContract {
    get_data_contract_fixture(None, 0, PlatformVersion::latest().protocol_version)
        .data_contract_owned()
}

/// `platform_version` with a compiled size cap every contract is over.
fn with_a_tiny_compiled_size_cap(platform_version: &PlatformVersion) -> PlatformVersion {
    let mut platform_version = platform_version.clone();
    platform_version.system_limits.max_compiled_contract_size = Some(100);
    platform_version
}

#[test]
fn should_refuse_a_contract_compiled_over_the_cap_and_charge_for_compiling_it() {
    let platform_version = with_a_tiny_compiled_size_cap(PlatformVersion::latest());
    let contract = fixture_contract();
    let compiled_size = contract
        .serialize_to_storage_bytes(&platform_version)
        .expect("expected the contract to compile")
        .len() as u64;
    let mut operations = vec![];
    let refused = contract.ensure_compiled_size(&mut operations, &platform_version);
    assert!(
        matches!(
            &refused,
            Err(ProtocolError::ConsensusError(error)) if matches!(
                error.as_ref(),
                ConsensusError::BasicError(
                    BasicError::DataContractCompiledMaxSizeExceededError(error)
                ) if error.max_compiled_size() == 100
                    && error.compiled_size() == compiled_size
            )
        ),
        "{refused:?}"
    );
    assert_eq!(
        operations,
        vec![ProtocolValidationOperation::ContractCompiledSizeValidation(
            compiled_size
        )]
    );

    // Under the cap of the latest version, admitted and charged alike
    let mut operations = vec![];
    contract
        .ensure_compiled_size(&mut operations, PlatformVersion::latest())
        .expect("expected the contract to fit the cap");
    assert_eq!(operations.len(), 1);
}

/// A contract of `types` document types carried as typed definitions at `platform_version`,
/// each of 100 short strings with both lengths: keywords a definition holds as bits of a
/// mask and a schema as strings, so its schema form takes about six times its wire bytes.
/// With the wire bytes of the contract it is built from.
#[cfg(feature = "json-conversion")]
fn contract_from_dense_definitions(
    types: usize,
    platform_version: &PlatformVersion,
) -> (DataContract, usize) {
    use crate::data_contract::document_type::definition::DocumentTypeDefinition;
    use platform_value::{platform_value, Value};

    let properties: Vec<(Value, Value)> = (0..100u64)
        .map(|position| {
            (
                Value::Text(format!("{position:x}")),
                platform_value!({
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 1,
                    "position": position,
                }),
            )
        })
        .collect();
    let definition = DocumentTypeDefinition::try_from_schema(
        &platform_value!({
            "type": "object",
            "properties": Value::Map(properties),
            "additionalProperties": false,
        }),
        platform_version,
    )
    .expect("expected the schema to read as a definition");
    let mut carried = DataContractInSerializationFormat::try_from_data_contract_for_transition(
        &fixture_contract(),
        platform_version,
    )
    .expect("expected the fixture to convert");
    let DataContractInSerializationFormat::V3(v3) = &mut carried else {
        panic!("expected the latest version to carry typed definitions");
    };
    v3.definitions = None;
    v3.document_definitions = (0..types)
        .map(|index| (format!("{index:x}"), definition.clone()))
        .collect();
    let wire_size = bincode::encode_to_vec(&carried, PLATFORM_BINCODE_CONFIG)
        .expect("expected to encode")
        .len();
    let contract =
        DataContract::try_from_platform_versioned(carried, true, &mut vec![], platform_version)
            .expect("expected the contract to register");
    (contract, wire_size)
}

/// From protocol version 16 a contract held as typed definitions, as one registered from them
/// is, is stored as them with its document types compiled, and the size Drive holds to
/// `max_serialized_size` is that of the definitions: the contract in format version 3, the
/// stored format's base. Validation
/// measures the same bytes and refuses with their size, so a contract over the cap never
/// reaches Drive, and charges the one serialization. A contract whose schemas would be over
/// the cap, as keywords written out take about six times the bytes of a definition's, is
/// admitted: no schema is stored.
#[cfg(feature = "json-conversion")]
#[test]
fn should_hold_the_definitions_of_a_contract_to_the_size_drive_stores_at() {
    let platform_version = PlatformVersion::latest();
    let max_serialized_size = platform_version.dpp.contract_versions.max_serialized_size;
    let (contract, wire_size) = contract_from_dense_definitions(12, platform_version);
    assert!(
        (wire_size as u64) < platform_version.system_limits.max_state_transition_size,
        "{wire_size} wire bytes"
    );
    let (stored, carried_size) = contract
        .serialize_to_storage_bytes_with_carried_size(platform_version)
        .expect("expected to measure the contract");
    // The size measured is that of the contract in format version 3
    let format_version_3 =
        DataContractInSerializationFormat::try_from_data_contract_with_definitions(
            &contract,
            platform_version,
        )
        .expect("expected the contract as definitions");
    assert_eq!(
        carried_size,
        bincode::encode_to_vec(&format_version_3, PLATFORM_BINCODE_CONFIG)
            .expect("expected to encode")
            .len()
    );
    // Its schemas would be over the cap; its definitions are not, and it is admitted
    let schema_form_size = contract
        .serialize_to_bytes_with_platform_version(platform_version)
        .expect("expected the contract in format version 1")
        .len();
    assert!(
        schema_form_size > max_serialized_size as usize,
        "{schema_form_size}"
    );
    assert!(
        carried_size <= max_serialized_size as usize,
        "{carried_size}"
    );
    let mut operations = vec![];
    assert!(contract
        .validate_compiled_size(&mut operations, platform_version)
        .expect("expected to validate")
        .is_valid());
    assert_eq!(
        operations,
        vec![ProtocolValidationOperation::ContractCompiledSizeValidation(
            stored.len() as u64
        )]
    );

    // With a cap its definitions are over, refused with the size Drive measures
    let mut capped = platform_version.clone();
    capped.dpp.contract_versions.max_serialized_size = carried_size as u32 - 1;
    let mut operations = vec![];
    let result = contract
        .validate_compiled_size(&mut operations, &capped)
        .expect("expected to validate");
    assert!(
        matches!(
            result.errors.as_slice(),
            [ConsensusError::BasicError(
                BasicError::DataContractMaxSerializedSizeExceededError(error)
            )] if error.serialized_size() == carried_size as u64
                && error.max_serialized_size() == carried_size as u32 - 1
        ),
        "{result:?}"
    );
    assert_eq!(
        operations,
        vec![ProtocolValidationOperation::ContractCompiledSizeValidation(
            stored.len() as u64
        )]
    );
}

/// Protocol version 15 carries schemas, so the size of a transition bounds the schema form
/// and the check stays the compiled size alone: the same contract is admitted there.
#[cfg(feature = "json-conversion")]
#[test]
fn should_not_check_the_schema_form_size_at_protocol_version_15() {
    let platform_version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
    let (contract, _) = contract_from_dense_definitions(12, PlatformVersion::latest());
    let mut operations = vec![];
    assert!(contract
        .validate_compiled_size(&mut operations, platform_version_15)
        .expect("expected to validate")
        .is_valid());
    assert_eq!(
        operations,
        vec![ProtocolValidationOperation::ContractCompiledSizeValidation(
            contract
                .serialize_to_storage_bytes(platform_version_15)
                .expect("expected the contract to compile")
                .len() as u64
        )]
    );
}

#[test]
fn should_neither_refuse_nor_charge_where_contracts_are_not_stored_compiled() {
    let platform_version = with_a_tiny_compiled_size_cap(
        PlatformVersion::get(14).expect("expected protocol version 14"),
    );
    let mut operations = vec![];
    fixture_contract()
        .ensure_compiled_size(&mut operations, &platform_version)
        .expect("expected nothing refused at protocol version 14");
    assert!(operations.is_empty());
}
