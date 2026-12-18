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
/// is, is stored as them alone, and the size Drive holds to `max_serialized_size` is that of
/// the definitions: the contract in format version 3, the bytes stored. Validation measures
/// the same bytes and refuses with their size, so a contract over the cap never reaches
/// Drive, and charges the measure of the contract with its compiled document types, which is
/// what the compiled size cap holds. A contract whose schemas would be over the first cap, as
/// keywords written out take about six times the bytes of a definition's, is admitted: no
/// schema is stored.
#[cfg(feature = "json-conversion")]
#[test]
fn should_hold_the_definitions_of_a_contract_to_the_size_drive_stores_at() {
    let platform_version = PlatformVersion::latest();
    let max_serialized_size = platform_version.dpp.contract_versions.max_serialized_size;
    let (contract, wire_size) = contract_from_dense_definitions(20, platform_version);
    assert!(
        (wire_size as u64)
            < platform_version
                .system_limits
                .max_contract_state_transition_size,
        "{wire_size} wire bytes"
    );
    let measured = contract
        .serialize_to_storage_bytes_with_capped_sizes(platform_version)
        .expect("expected to measure the contract");
    let carried_size = measured.carried_size;
    // Stored as its definitions alone, and measured with its compiled document types
    assert_eq!(measured.bytes[0], 3);
    assert_eq!(carried_size, measured.bytes.len());
    assert_eq!(
        measured.compiled_size as u64,
        measured.bytes.len() as u64 + compiled_document_types_size(&contract, platform_version)
    );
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
    let schema_form = contract
        .clone()
        .into_schema_holding()
        .serialize_to_bytes_with_platform_version(platform_version)
        .expect("expected the contract in format version 1");
    assert_eq!(schema_form[0], 1);
    let schema_form_size = schema_form.len();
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
            measured.compiled_size as u64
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
            measured.compiled_size as u64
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

/// The document schemas and `$defs` of a contract whose `types` document types each hold one
/// property, a `$ref` to one shared definition: an object of `objects` objects of `integers`
/// integers each. The definition is written once and built into every document type. An
/// integer is declared as `integer_type`: `"i64"`, the type a schema of protocol version 16
/// names, or `"integer"`, which an earlier one leaves to its bounds, and which is an `i64`
/// with none.
#[cfg(feature = "json-conversion")]
fn expanding_schemas(
    types: usize,
    objects: usize,
    integers: usize,
    integer_type: &str,
) -> (
    std::collections::BTreeMap<String, platform_value::Value>,
    std::collections::BTreeMap<String, platform_value::Value>,
) {
    use platform_value::{platform_value, Value};

    let members = |count: usize, member: &dyn Fn(usize) -> Value| {
        Value::Map(
            (0..count)
                .map(|position| (Value::Text(format!("m{position}")), member(position)))
                .collect(),
        )
    };
    let shared = platform_value!({
        "type": "object",
        "properties": members(objects, &|object| platform_value!({
            "type": "object",
            "properties": members(integers, &|integer| platform_value!({
                "type": integer_type,
                "position": integer as u64,
            })),
            "additionalProperties": false,
            "position": object as u64,
        })),
        "additionalProperties": false,
    });
    let document_schemas = (0..types)
        .map(|index| {
            (
                format!("t{index}"),
                platform_value!({
                    "type": "object",
                    "properties": { "p": { "$ref": "#/$defs/shared", "position": 0 } },
                    "additionalProperties": false,
                }),
            )
        })
        .collect();
    (
        document_schemas,
        [("shared".to_string(), shared)].into_iter().collect(),
    )
}

/// The contract of [`expanding_schemas`] as a transition of the latest protocol version
/// carries it, as typed definitions, and as one of protocol version 15 does, as schemas.
#[cfg(feature = "json-conversion")]
fn expanding_contract_carried_both_ways(
    types: usize,
    objects: usize,
    integers: usize,
) -> (
    DataContractInSerializationFormat,
    DataContractInSerializationFormat,
) {
    use crate::data_contract::document_type::definition::{
        DocumentTypeDefinition, SchemaDefinitions,
    };

    let latest = PlatformVersion::latest();
    let (document_schemas, schema_defs) = expanding_schemas(types, objects, integers, "i64");
    let mut as_definitions =
        DataContractInSerializationFormat::try_from_data_contract_for_transition(
            &fixture_contract(),
            latest,
        )
        .expect("expected the fixture to convert");
    let DataContractInSerializationFormat::V3(v3) = &mut as_definitions else {
        panic!("expected the latest version to carry typed definitions");
    };
    v3.definitions = Some(
        SchemaDefinitions::try_from_schema_defs(&schema_defs, latest)
            .expect("expected the `$defs` to read as definitions"),
    );
    v3.document_definitions = document_schemas
        .iter()
        .map(|(name, schema)| {
            (
                name.clone(),
                DocumentTypeDefinition::try_from_schema(schema, latest)
                    .expect("expected the schema to read as a definition"),
            )
        })
        .collect();

    let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
    let (document_schemas, schema_defs) = expanding_schemas(types, objects, integers, "integer");
    let mut as_schemas = DataContractInSerializationFormat::try_from_data_contract_for_transition(
        &fixture_contract(),
        version_15,
    )
    .expect("expected the fixture to convert");
    let DataContractInSerializationFormat::V1(v1) = &mut as_schemas else {
        panic!("expected protocol version 15 to carry schemas");
    };
    v1.schema_defs = Some(schema_defs);
    v1.document_schemas = document_schemas;
    (as_definitions, as_schemas)
}

/// The bytes the compiled document types of `contract` encode to, as the map of them a
/// contract stored compiled holds beside its base.
#[cfg(feature = "json-conversion")]
fn compiled_document_types_size(
    contract: &DataContract,
    platform_version: &PlatformVersion,
) -> u64 {
    use crate::data_contract::accessors::v0::DataContractV0Getters;
    use crate::data_contract::document_type::serialized_version::DocumentTypeInSerializationFormat;
    use std::collections::BTreeMap;

    let compiled: BTreeMap<String, DocumentTypeInSerializationFormat> = contract
        .document_types()
        .iter()
        .map(|(name, document_type)| {
            (
                name.clone(),
                DocumentTypeInSerializationFormat::try_from_document_type(
                    document_type.as_ref(),
                    contract.contract_definitions(),
                    platform_version,
                )
                .expect("expected the document type to compile"),
            )
        })
        .collect();
    bincode::encode_to_vec(&compiled, PLATFORM_BINCODE_CONFIG)
        .expect("expected the compiled document types to encode")
        .len() as u64
}

/// A definition shared through `$defs` is written once and built into every document type
/// that refers to it, so a contract of few stored bytes can build to many. The compiled size
/// cap is what bounds that: a contract held as typed definitions is stored as them alone, and
/// is still held to `max_compiled_contract_size` on its stored bytes plus the bytes its
/// compiled document types encode to, which are measured and stored nowhere. 40 document
/// types each referring to an object of 8 objects of 100 integers expand to 257,600 bytes,
/// within `max_expanded_definitions_size`, and compile to about 1.4 MB: they register under the
/// rules of registration and are refused by the size check, as protocol version 15 refuses the
/// same contract built from its schemas, where the compiled types are stored.
#[cfg(feature = "json-conversion")]
#[test]
fn should_refuse_a_contract_of_definitions_that_builds_over_the_compiled_size_cap() {
    use crate::data_contract::accessors::v0::DataContractV0Getters;
    use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
    use crate::data_contract::document_type::write_backs;

    let latest = PlatformVersion::latest();
    let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
    let max_compiled_size = latest
        .system_limits
        .max_compiled_contract_size
        .expect("expected the latest version to cap compiled contracts");
    let (as_definitions, as_schemas) = expanding_contract_carried_both_ways(40, 8, 100);

    // Registered from its definitions, under the rules of registration
    let contract =
        DataContract::try_from_platform_versioned(as_definitions, true, &mut vec![], latest)
            .expect("expected the contract to register from its definitions");
    assert!(contract.is_held_as_definitions());
    assert_eq!(
        contract
            .document_types()
            .values()
            .map(|document_type| document_type.flattened_properties().len())
            .sum::<usize>(),
        40 * 8 * 100
    );
    let stored = contract
        .serialize_to_storage_bytes(latest)
        .expect("expected the contract to serialize for storage");
    assert_eq!(stored[0], 3);
    assert!(stored.len() <= latest.dpp.contract_versions.max_serialized_size as usize);

    // The size check measures the stored bytes with the compiled document types, charges for
    // that many bytes and refuses the contract. No held definition is asked for its schema to
    // measure it: the count of schemas written back for a holder stays as it was
    let before = write_backs();
    let compiled_size = stored.len() as u64 + compiled_document_types_size(&contract, latest);
    let mut operations = vec![];
    let result = contract
        .validate_compiled_size(&mut operations, latest)
        .expect("expected to validate");
    assert_eq!(
        write_backs(),
        before,
        "a held definition was asked for its schema"
    );
    assert!(compiled_size > u64::from(max_compiled_size));
    assert!(
        matches!(
            result.errors.as_slice(),
            [ConsensusError::BasicError(
                BasicError::DataContractCompiledMaxSizeExceededError(error)
            )] if error.compiled_size() == compiled_size
                && error.max_compiled_size() == max_compiled_size
        ),
        "{:?}",
        result.errors
    );
    assert_eq!(
        operations,
        vec![ProtocolValidationOperation::ContractCompiledSizeValidation(
            compiled_size
        )]
    );

    // The same contract built from its schemas at protocol version 15, where the compiled
    // document types are stored, is refused by the same check
    let contract =
        DataContract::try_from_platform_versioned(as_schemas, true, &mut vec![], version_15)
            .expect("expected the contract to register from its schemas");
    assert!(!contract.is_held_as_definitions());
    let stored_size = contract
        .serialize_to_storage_bytes(version_15)
        .expect("expected the contract to compile")
        .len() as u64;
    let result = contract
        .validate_compiled_size(&mut vec![], version_15)
        .expect("expected to validate");
    assert!(
        matches!(
            result.errors.as_slice(),
            [ConsensusError::BasicError(
                BasicError::DataContractCompiledMaxSizeExceededError(error)
            )] if error.compiled_size() == stored_size
                && error.max_compiled_size() == max_compiled_size
        ),
        "{:?}",
        result.errors
    );
}

/// A client is given a contract held as definitions as them, by a query answered without a
/// proof among others, and reads the bytes with or without validation. Either read is
/// bounded: bytes whose definitions build past what a node stores are refused once the
/// document types built compile to more than the cap, not built whole. The size a contract
/// compiles to is no rule of registration, which holds a contract to it in a step of its own
/// after the build, so the validated read is stopped by the same budget.
#[cfg(feature = "json-conversion")]
#[test]
fn should_stop_building_a_contract_read_untrusted_past_the_compiled_size_cap() {
    use crate::serialization::{
        PlatformDeserializableWithBytesLenFromVersionedStructureUntrusted,
        PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted,
        PlatformLimitDeserializableFromVersionedStructureUntrusted,
    };

    let latest = PlatformVersion::latest();
    let (as_definitions, _) = expanding_contract_carried_both_ways(200, 8, 100);
    let bytes = bincode::encode_to_vec(&as_definitions, PLATFORM_BINCODE_CONFIG)
        .expect("expected the contract to encode");
    assert_eq!(bytes[0], 3);
    assert!(bytes.len() <= latest.dpp.contract_versions.max_serialized_size as usize);

    let stopped = |error: ProtocolError| {
        let message = error.to_string();
        assert!(
            message.contains("document types compile to at least"),
            "{message}"
        );
        // Far fewer than the 200 document types the contract declares were built
        let built: usize = message
            .split("its first ")
            .nth(1)
            .and_then(|rest| rest.split(' ').next())
            .and_then(|count| count.parse().ok())
            .unwrap_or_else(|| panic!("expected the count of document types built: {message}"));
        assert!(built < 50, "{built} document types were built");
    };
    stopped(
        DataContract::versioned_deserialize_untrusted(&bytes, false, latest)
            .expect_err("expected the read to stop"),
    );
    stopped(
        DataContract::versioned_deserialize_with_bytes_len_untrusted(&bytes, false, latest)
            .expect_err("expected the read to stop"),
    );
    // Under the rules of registration the definitions are refused before anything is built:
    // they expand past `max_expanded_definitions_size`
    let expanded = |error: ProtocolError| {
        assert!(
            matches!(
                &error,
                ProtocolError::ConsensusError(error) if matches!(
                    error.as_ref(),
                    ConsensusError::BasicError(
                        BasicError::DataContractExpandedDefinitionsSizeExceededError(_)
                    )
                )
            ),
            "{error}"
        );
    };
    expanded(
        DataContract::versioned_deserialize_untrusted(&bytes, true, latest)
            .expect_err("expected the read to be refused"),
    );
    expanded(
        DataContract::versioned_deserialize_with_bytes_len_untrusted(&bytes, true, latest)
            .expect_err("expected the read to be refused"),
    );
    // The decoder with a decoding limit of its own reads untrusted bytes too, always under
    // validation, through the same build. Its limit admits only small contracts of
    // definitions, none of which compiles near the cap, so the budget is shown at work under
    // a cap lowered to what one document type of a small contract compiles past
    let (small, _) = expanding_contract_carried_both_ways(5, 1, 10);
    let small_bytes =
        bincode::encode_to_vec(&small, PLATFORM_BINCODE_CONFIG).expect("expected to encode");
    let registered = DataContract::try_from_platform_versioned(small, true, &mut vec![], latest)
        .expect("expected the small contract to register");
    assert_eq!(
        DataContract::versioned_limit_deserialize_untrusted(&small_bytes, latest)
            .expect("expected the small contract to be read"),
        registered
    );
    let lowered = with_a_tiny_compiled_size_cap(latest);
    let error = DataContract::versioned_limit_deserialize_untrusted(&small_bytes, &lowered)
        .expect_err("expected the read to stop under the lowered cap")
        .to_string();
    assert!(
        error.contains("its first 1 document types compile to at least"),
        "{error}"
    );
    // The build that is not for untrusted bytes builds the same contract whole, without
    // validation
    DataContract::try_from_platform_versioned(as_definitions, false, &mut vec![], latest)
        .expect("expected the contract to build whole without validation");

    // Its definitions held to 20 document types build under the cap, and are read
    let (within, _) = expanding_contract_carried_both_ways(20, 8, 100);
    let bytes =
        bincode::encode_to_vec(&within, PLATFORM_BINCODE_CONFIG).expect("expected to encode");
    let registered = DataContract::try_from_platform_versioned(within, true, &mut vec![], latest)
        .expect("expected the contract to register");
    for full_validation in [false, true] {
        let read = DataContract::versioned_deserialize_untrusted(&bytes, full_validation, latest)
            .expect("expected a contract a node stores to be read");
        assert!(read.is_held_as_definitions());
        assert_eq!(read, registered, "full validation: {full_validation}");
    }
}

/// A protocol version before 16 builds no document type from a definition. A contract of
/// typed definitions read there is refused as not supported, as it was before the untrusted
/// decoders walked definitions first: a client telling a newer format by that error still
/// can, with and without validation.
#[cfg(feature = "json-conversion")]
#[test]
fn should_refuse_a_contract_of_definitions_as_not_supported_before_protocol_version_16() {
    use crate::serialization::PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted;

    let (as_definitions, _) = expanding_contract_carried_both_ways(2, 1, 3);
    let bytes = bincode::encode_to_vec(&as_definitions, PLATFORM_BINCODE_CONFIG)
        .expect("expected the contract to encode");
    for protocol_version in [9, 14, 15] {
        let platform_version =
            PlatformVersion::get(protocol_version).expect("expected the protocol version");
        for full_validation in [false, true] {
            let error = DataContract::versioned_deserialize_untrusted(
                &bytes,
                full_validation,
                platform_version,
            )
            .expect_err("expected the contract to be refused");
            assert!(
                matches!(error, ProtocolError::NotSupported(_)),
                "protocol version {protocol_version}, full validation {full_validation}: {error}"
            );
        }
    }
}

/// The untrusted decoders decode a contract of typed definitions from no more bytes than a
/// node stores a contract in: a longer one is refused before its definitions are decoded,
/// checked for their one form or walked. The walk of registration visits the contract's
/// definitions once for each document type, and nothing else bounds bytes a caller hands in.
/// Validated or not, a contract one byte over that size is refused with the size, and the
/// same contract within it is read, also where other bytes follow it.
#[cfg(feature = "json-conversion")]
#[test]
fn should_hold_a_contract_of_definitions_read_untrusted_to_the_size_a_node_stores() {
    use crate::serialization::{
        PlatformDeserializableWithBytesLenFromVersionedStructureUntrusted,
        PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted,
    };

    let latest = PlatformVersion::latest();
    let (within, _) = expanding_contract_carried_both_ways(20, 8, 100);
    let bytes =
        bincode::encode_to_vec(&within, PLATFORM_BINCODE_CONFIG).expect("expected to encode");
    assert_eq!(bytes[0], 3);
    // A second contract follows the first in the bytes: only the first is measured
    let mut followed = bytes.clone();
    followed.extend_from_slice(&bytes);

    let mut exact = latest.clone();
    exact.dpp.contract_versions.max_serialized_size = bytes.len() as u32;
    let mut one_under = latest.clone();
    one_under.dpp.contract_versions.max_serialized_size = bytes.len() as u32 - 1;
    for full_validation in [false, true] {
        DataContract::versioned_deserialize_untrusted(&bytes, full_validation, &exact)
            .expect("expected a contract of that size to be read");
        let (_, consumed) = DataContract::versioned_deserialize_with_bytes_len_untrusted(
            &followed,
            full_validation,
            &exact,
        )
        .expect("expected the first contract to be read");
        assert_eq!(consumed, bytes.len());

        let refused = |error: ProtocolError| {
            let message = error.to_string();
            assert!(
                message.contains(&format!(
                    "its typed definitions do not end within the {} bytes a node stores a \
                     contract in",
                    bytes.len() - 1
                )),
                "{message}"
            );
        };
        refused(
            DataContract::versioned_deserialize_untrusted(&bytes, full_validation, &one_under)
                .expect_err("expected bytes over the size to be refused"),
        );
        refused(
            DataContract::versioned_deserialize_with_bytes_len_untrusted(
                &followed,
                full_validation,
                &one_under,
            )
            .expect_err("expected bytes over the size to be refused"),
        );
    }

    // Bytes that do not decode are refused with what is wrong with them, not with the size,
    // however many bytes follow: only a contract that runs out of the window is too long
    let mut invalid = vec![3u8];
    invalid.extend(std::iter::repeat_n(0xfc, 2 * bytes.len()));
    for full_validation in [false, true] {
        let message =
            DataContract::versioned_deserialize_untrusted(&invalid, full_validation, &one_under)
                .expect_err("expected bytes that do not decode to be refused")
                .to_string();
        assert!(
            message.contains("unable to deserialize DataContract")
                && !message.contains("do not end within"),
            "{message}"
        );
    }

    // A contract of schemas is not held to it here: its build is as it always was
    let schemas = fixture_contract()
        .into_schema_holding()
        .serialize_to_bytes_with_platform_version(latest)
        .expect("expected the fixture in the format that holds schemas");
    assert_eq!(schemas[0], 1);
    let mut tiny = latest.clone();
    tiny.dpp.contract_versions.max_serialized_size = 1;
    DataContract::versioned_deserialize_untrusted(&schemas, false, &tiny)
        .expect("expected a contract of schemas to be read as before");
}

/// The most document types, each referring to one shared object of 100 integers, whose
/// contract the size check admits: with one more it is over the compiled size cap. A reader
/// of its stored bytes that nothing has authenticated bounds the build by a floor of what the
/// document types compile to; the floor of this contract, as dense in properties as a
/// contract is, stays under what it compiles to, so the bounded build builds it, to the
/// contract registered. With one more document type the size check refuses the contract.
#[cfg(feature = "json-conversion")]
#[test]
fn should_build_a_contract_just_under_the_compiled_size_cap_from_unauthenticated_bytes() {
    use crate::data_contract::accessors::v0::DataContractV0Getters;
    use crate::data_contract::document_type::serialized_version::DocumentTypeInSerializationFormat;

    let platform_version = PlatformVersion::latest();
    let max_compiled_size = platform_version
        .system_limits
        .max_compiled_contract_size
        .expect("expected the latest version to cap compiled contracts")
        as usize;
    let carried = |types: usize| expanding_contract_carried_both_ways(types, 1, 100).0;
    let registered = |types: usize| {
        DataContract::try_from_platform_versioned(
            carried(types),
            true,
            &mut vec![],
            platform_version,
        )
        .expect("expected the contract to register")
    };
    let compiled_size = |contract: &DataContract| {
        contract
            .serialize_to_storage_bytes_with_capped_sizes(platform_version)
            .expect("expected to measure the contract")
            .compiled_size
    };
    let one = compiled_size(&registered(1));
    let per_type = compiled_size(&registered(2)) - one;
    let mut types = 1 + (max_compiled_size - one) / per_type;
    while compiled_size(&registered(types)) > max_compiled_size {
        types -= 1;
    }
    while compiled_size(&registered(types + 1)) <= max_compiled_size {
        types += 1;
    }
    let contract = registered(types);
    let measured = contract
        .serialize_to_storage_bytes_with_capped_sizes(platform_version)
        .expect("expected to measure the contract");
    assert!(measured.compiled_size <= max_compiled_size);
    assert!(measured.compiled_size + 2 * per_type > max_compiled_size);
    assert!(contract
        .validate_compiled_size(&mut vec![], platform_version)
        .expect("expected to validate")
        .is_valid());

    // The floor of its document types is under what they compile to, though well over half
    let floor: u64 = contract
        .document_types()
        .values()
        .map(|document_type| {
            DocumentTypeInSerializationFormat::compiled_size_floor(
                document_type.as_ref(),
                platform_version,
            )
            .expect("expected a floor")
        })
        .sum();
    let compiled_types_size = compiled_document_types_size(&contract, platform_version);
    assert!(
        floor <= compiled_types_size,
        "{floor} > {compiled_types_size}"
    );
    assert!(floor * 2 > compiled_types_size, "{floor}");
    assert!(floor <= max_compiled_size as u64);

    // So the bounded build of its stored bytes builds it
    let (stored, _) = bincode::decode_from_slice::<DataContractInSerializationFormat, _>(
        &measured.bytes,
        PLATFORM_BINCODE_CONFIG,
    )
    .expect("expected the stored contract to decode");
    assert_eq!(
        DataContract::try_from_unauthenticated_stored_format(stored, platform_version)
            .expect("expected the bounded build to build a contract a node stores"),
        contract
    );

    // One more document type, and the size check refuses the contract for what it compiles
    // to, with its carried bytes still within their own cap
    let over = registered(types + 1);
    let measured = over
        .serialize_to_storage_bytes_with_capped_sizes(platform_version)
        .expect("expected to measure the contract");
    assert!(
        measured.carried_size
            <= platform_version.dpp.contract_versions.max_serialized_size as usize
    );
    assert!(measured.compiled_size > max_compiled_size);
    let result = over
        .validate_compiled_size(&mut vec![], platform_version)
        .expect("expected to validate");
    // The error reports the size measured and the cap
    match result.errors.as_slice() {
        [ConsensusError::BasicError(BasicError::DataContractCompiledMaxSizeExceededError(error))] =>
        {
            assert_eq!(error.compiled_size(), measured.compiled_size as u64);
            assert_eq!(error.max_compiled_size() as usize, max_compiled_size);
        }
        errors => panic!("expected the compiled size error alone, got {errors:?}"),
    }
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

/// A definition shared through `$defs` is built into every document type that refers to it.
/// 200 document types each referring to an object of 8 objects of 100 integers expand to far
/// more than `max_expanded_definitions_size`: registration refuses them before anything is
/// built, with the size they expand to, and a mempool's check before its parse gives the same
/// refusal. 40 of them expand to less, and register.
#[cfg(feature = "json-conversion")]
#[test]
fn should_refuse_definitions_expanding_past_the_cap_before_building_them_in_a_block_and_a_mempool()
{
    use crate::data_contract::document_type::definition::expanded_definitions_size;

    let latest = PlatformVersion::latest();
    let max_expanded_size = latest
        .system_limits
        .max_expanded_definitions_size
        .expect("expected the latest version to cap expanded definitions");
    let (over, _) = expanding_contract_carried_both_ways(200, 8, 100);
    let DataContractInSerializationFormat::V3(v3) = &over else {
        panic!("expected typed definitions");
    };
    let expanded_size =
        expanded_definitions_size(&v3.document_definitions, v3.definitions.as_ref(), None)
            .expect("expected to measure");
    assert!(expanded_size > u64::from(max_expanded_size));
    let refused = |error: &ConsensusError| {
        assert!(
            matches!(
                error,
                ConsensusError::BasicError(
                    BasicError::DataContractExpandedDefinitionsSizeExceededError(error)
                ) if error.expanded_size() == expanded_size
                    && error.max_expanded_size() == max_expanded_size
            ),
            "{error:?}"
        );
    };

    let registration =
        DataContract::try_from_platform_versioned(over.clone(), true, &mut vec![], latest)
            .expect_err("expected registration to refuse the contract");
    let ProtocolError::ConsensusError(registration) = registration else {
        panic!("expected a consensus error: {registration:?}");
    };
    refused(&registration);
    refused(
        &over
            .first_schema_depth_error_for_mempool(latest)
            .expect("expected the mempool check to run")
            .expect("expected the mempool check to refuse the contract"),
    );

    let (within, _) = expanding_contract_carried_both_ways(40, 8, 100);
    let DataContractInSerializationFormat::V3(v3) = &within else {
        panic!("expected typed definitions");
    };
    assert!(
        expanded_definitions_size(&v3.document_definitions, v3.definitions.as_ref(), None)
            .expect("expected to measure")
            <= u64::from(max_expanded_size)
    );
    assert_eq!(
        within
            .first_schema_depth_error_for_mempool(latest)
            .expect("expected the mempool check to run"),
        None
    );
    DataContract::try_from_platform_versioned(within, true, &mut vec![], latest)
        .expect("expected the contract within the cap to register");
}

/// [`DataContract::compiled_size_cap`] is the cap [`DataContract::validate_compiled_size`]
/// holds a contract to: at every protocol version, with the cap lowered so that any contract
/// is over it, the check refuses a contract exactly where this names a cap. And no protocol
/// version that builds document types from schemas with generation 0 of the build, which
/// counts nothing, holds a contract to a compiled size.
#[test]
fn should_name_the_compiled_size_cap_the_block_check_holds_a_contract_to() {
    use platform_version::version::PLATFORM_VERSIONS;

    let mut capped = 0;
    for platform_version in PLATFORM_VERSIONS {
        let protocol_version = platform_version.protocol_version;
        let lowered = with_a_tiny_compiled_size_cap(platform_version);
        let contract = get_data_contract_fixture(None, 0, protocol_version).data_contract_owned();
        let refused = !contract
            .validate_compiled_size(&mut vec![], &lowered)
            .expect("expected to validate")
            .is_valid();
        let cap = DataContract::compiled_size_cap(&lowered).expect("expected a known version");
        assert_eq!(
            cap.is_some(),
            refused,
            "protocol version {protocol_version}"
        );
        if refused {
            capped += 1;
            assert_eq!(cap, Some(100));
        }
        if platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .class_method_versions
            .create_document_types_from_document_schemas
            == 0
        {
            assert_eq!(
                DataContract::compiled_size_cap(platform_version)
                    .expect("expected a known version"),
                None,
                "protocol version {protocol_version}"
            );
        }
    }
    assert!(
        capped >= 2,
        "{capped} protocol versions hold a compiled size"
    );
}

/// A mempool builds a transition's contract without validation, and stops once the document
/// types built compile past the cap a block holds the contract to; a block refuses such a
/// contract too, after building it whole. 200 document types each referring to an object of 8
/// objects of 100 integers, carried as typed definitions at the latest protocol version and
/// as schemas at protocol version 15: the mempool refuses each with the error a block refuses
/// it with, carrying a lower bound of the compiled size, after building a few of the 200.
#[cfg(feature = "json-conversion")]
#[test]
fn should_stop_a_mempool_build_past_the_compiled_size_cap_a_block_refuses_it_for() {
    use crate::data_contract::accessors::v0::DataContractV0Getters;
    use crate::data_contract::document_type::serialized_version::DocumentTypeInSerializationFormat;

    let latest = PlatformVersion::latest();
    let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
    let (as_definitions, as_schemas) = expanding_contract_carried_both_ways(200, 8, 100);
    for (carried, platform_version) in [(as_definitions, latest), (as_schemas, version_15)] {
        let protocol_version = platform_version.protocol_version;
        let max_compiled_size = platform_version
            .system_limits
            .max_compiled_contract_size
            .expect("expected the version to cap compiled contracts");

        // A block builds it whole, then refuses it for its compiled size
        let whole = DataContract::try_from_platform_versioned(
            carried.clone(),
            false,
            &mut vec![],
            platform_version,
        )
        .expect("expected the contract to build whole without validation");
        assert_eq!(whole.document_types().len(), 200);
        let block_compiled_size = match whole
            .validate_compiled_size(&mut vec![], platform_version)
            .expect("expected to validate")
            .errors
            .as_slice()
        {
            [ConsensusError::BasicError(BasicError::DataContractCompiledMaxSizeExceededError(
                error,
            ))] => error.compiled_size(),
            errors => panic!("protocol version {protocol_version}: {errors:?}"),
        };
        // The 200 document types are alike: each takes the same lower bound
        let per_document_type = DocumentTypeInSerializationFormat::compiled_size_floor(
            whole
                .document_types()
                .values()
                .next()
                .expect("expected a document type")
                .as_ref(),
            platform_version,
        )
        .expect("expected to measure a document type");

        let refusal = DataContract::try_from_carried_format_for_mempool(
            carried,
            &mut vec![],
            platform_version,
        )
        .expect_err("expected the mempool to refuse the contract");
        let ProtocolError::ConsensusError(refusal) = refusal else {
            panic!("protocol version {protocol_version}: {refusal:?}");
        };
        let ConsensusError::BasicError(BasicError::DataContractCompiledMaxSizeExceededError(
            refusal,
        )) = *refusal
        else {
            panic!("protocol version {protocol_version}: {refusal:?}");
        };
        assert_eq!(refusal.max_compiled_size(), max_compiled_size);
        // Stopped by the first document type past the cap, its size a lower bound under what
        // the block measures
        assert!(refusal.compiled_size() > u64::from(max_compiled_size));
        assert!(
            refusal.compiled_size() <= u64::from(max_compiled_size) + per_document_type,
            "protocol version {protocol_version}"
        );
        assert!(refusal.compiled_size() < block_compiled_size);
        let built = refusal.compiled_size().div_ceil(per_document_type);
        assert!(
            built < 50,
            "protocol version {protocol_version}: {built} of 200 document types were built"
        );
    }
}

/// Within the cap, a mempool builds the contract a block builds without validation, from
/// definitions and from schemas. Where blocks hold no contract to a compiled size (protocol
/// version 14, its cap lowered so that the contract is over it), the mempool builds the
/// contract whole, and refuses nothing a block accepts.
#[cfg(feature = "json-conversion")]
#[test]
fn should_build_in_a_mempool_what_a_block_builds_where_the_cap_does_not_stop_it() {
    let latest = PlatformVersion::latest();
    let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
    let (as_definitions, as_schemas) = expanding_contract_carried_both_ways(20, 8, 100);
    for (carried, platform_version) in [(as_definitions, latest), (as_schemas.clone(), version_15)]
    {
        let whole = DataContract::try_from_platform_versioned(
            carried.clone(),
            false,
            &mut vec![],
            platform_version,
        )
        .expect("expected the contract to build");
        assert!(whole
            .validate_compiled_size(&mut vec![], platform_version)
            .expect("expected to validate")
            .is_valid());
        assert_eq!(
            DataContract::try_from_carried_format_for_mempool(
                carried,
                &mut vec![],
                platform_version
            )
            .expect("expected the mempool to build the contract"),
            whole,
            "protocol version {}",
            platform_version.protocol_version
        );
    }

    let version_14 = with_a_tiny_compiled_size_cap(
        PlatformVersion::get(14).expect("expected protocol version 14"),
    );
    let whole = DataContract::try_from_platform_versioned(
        as_schemas.clone(),
        false,
        &mut vec![],
        &version_14,
    )
    .expect("expected the contract to build at protocol version 14");
    assert!(whole
        .validate_compiled_size(&mut vec![], &version_14)
        .expect("expected to validate")
        .is_valid());
    assert_eq!(
        DataContract::try_from_carried_format_for_mempool(as_schemas, &mut vec![], &version_14)
            .expect("expected the mempool to build the contract whole"),
        whole
    );
}

/// A contract of schemas stored before protocol version 15 was held to no compiled size, so a
/// reader of stored bytes builds one whole, however far past the cap it compiles, as it always
/// did. A mempool, which builds a contract a block will hold to the cap, stops the same one.
#[cfg(feature = "json-conversion")]
#[test]
fn should_read_a_stored_contract_of_schemas_whole_where_a_mempool_stops_it() {
    use crate::data_contract::accessors::v0::DataContractV0Getters;

    let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
    let (_, as_schemas) = expanding_contract_carried_both_ways(200, 8, 100);
    let read = DataContract::try_from_unauthenticated_stored_format(as_schemas.clone(), version_15)
        .expect("expected a stored contract of schemas to be read whole");
    assert_eq!(read.document_types().len(), 200);
    assert!(!read
        .validate_compiled_size(&mut vec![], version_15)
        .expect("expected to validate")
        .is_valid());
    DataContract::try_from_carried_format_for_mempool(as_schemas, &mut vec![], version_15)
        .expect_err("expected the mempool to stop the same contract");
}
