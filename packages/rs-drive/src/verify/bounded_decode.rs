use crate::drive::votes::storage_form::contested_document_resource_reference_storage_form::ContestedDocumentResourceVoteReferenceStorageForm;
use crate::drive::votes::storage_form::yes_no_vote_reference_storage_form::YesNoVoteReferenceStorageForm;
use crate::error::drive::DriveError;
use crate::error::proof::ProofError;
use crate::error::Error;
use dpp::bincode;
use dpp::data_contract::config::DataContractConfig;
use dpp::data_contract::serialized_version::{
    DataContractInSerializationFormat, UnauthenticatedContractError,
};
use dpp::platform_serialization::PLATFORM_BINCODE_CONFIG;
use dpp::prelude::DataContract;
use dpp::voting::emergency_switch::{EmergencySwitchFlip, EmergencySwitchStatus};
use dpp::ProtocolError;
use platform_version::version::PlatformVersion;

/// Maximum decoded resource budget for a proof-derived vote reference.
///
/// Canonical vote references contain only a short, bounded Drive path. This
/// leaves substantial compatibility headroom while preventing compact length
/// prefixes from requesting attacker-selected allocations.
const MAX_VOTE_REFERENCE_DECODE_BYTES: usize = 64 * 1024;

/// Maximum in-memory decode budget for a proof-derived data contract.
///
/// Contract input bytes are separately capped by the active protocol version: in a format
/// that holds no compiled document type by `max_serialized_size` (100,000 bytes from protocol version 16),
/// and stored compiled (format version 2, from a protocol version whose storage selector is
/// at least 2) by `max_compiled_contract_size` (1 MiB). Bincode charges this budget for decoded containers
/// rather than wire bytes, so the larger value preserves ample compatibility headroom while
/// still bounding hostile compact length prefixes before a proof root is trusted.
const MAX_CONTRACT_DECODE_MEMORY_BYTES: usize = 16 * 1024 * 1024;

/// The first byte of a contract stored in format version 2, the schemas with the compiled
/// document types: its format version, which bincode writes as a single byte.
const COMPILED_CONTRACT_FORMAT_TAG: u8 = 2;

/// The first byte of a contract stored in format version 3, its typed definitions alone, as
/// state holds a contract held as definitions from protocol version 16.
const DEFINITIONS_CONTRACT_FORMAT_TAG: u8 = 3;

/// The contract a proof's item holds, decoded before the proof is checked against a signed
/// root, so under bounds on everything the bytes can ask for.
///
/// A contract stored in format version 2 or 3 is read only where the verifying protocol
/// version stores that format (`contract_storage_serialization_version` at least the
/// format's), and refused unread before it. Its format version must be written as the one
/// byte a node writes, since that byte is what the gate and the size cap are read from.
///
/// A contract in format version 3 holds no compiled document type: each is built here from
/// its typed definition, and what a build makes of the bytes is not bounded by their length.
/// A `$defs` graph that reaches one definition along many paths expands exponentially in a
/// build without validation, and a definition shared through `$defs` is built into every
/// document type that refers to it. So the build is bounded in these steps, in this order:
///
/// 1. the bytes are held to `max_serialized_size`, as those of any contract without
///    compiled document types;
/// 2. the decoded definitions pass the depth, `$ref` cycle and reference walk a mempool
///    runs before its own build without validation, which is linear in the definitions,
///    refuses what would expand, and holds each document type to reaching each definition
///    once;
/// 3. the document types are then built one at a time, each adding a lower bound of what
///    it compiles to, and the build stops once they compile to more than
///    `max_compiled_contract_size`, which registration and Drive hold a stored contract's
///    bytes plus its compiled document types to;
/// 4. no pattern of a contested index is compiled: each is left to its first match;
/// 5. no index lists more properties than registration admits, checked before the build:
///    the index structure of a document type is as deep as its longest index, and is built,
///    compared and dropped by recursion.
///
/// DPP runs steps 2 to 5 (`DataContract::try_from_unauthenticated_stored_format`).
/// Registration ran the same walk under full validation and the same cap, so a contract in
/// state passes both and an honest proof decodes; an item that fails either is no contract a
/// node stored, and is refused as a corrupted proof.
pub(super) fn decode_proof_data_contract(
    serialized_contract: &[u8],
    platform_version: &PlatformVersion,
) -> Result<DataContract, Error> {
    // Only a protocol version that stores contracts in a format has one in state: before it,
    // an item in that format is refused unread. A later version still holds the contracts
    // stored in an earlier format
    let contract_versions = &platform_version.dpp.contract_versions;
    let stored_tag = serialized_contract.first().copied().filter(|tag| {
        [
            COMPILED_CONTRACT_FORMAT_TAG,
            DEFINITIONS_CONTRACT_FORMAT_TAG,
        ]
        .contains(tag)
    });
    if let Some(tag) = stored_tag
        .filter(|tag| contract_versions.contract_storage_serialization_version < u16::from(*tag))
    {
        let format = if tag == COMPILED_CONTRACT_FORMAT_TAG {
            "the compiled format"
        } else {
            "format version 3, typed definitions"
        };
        return Err(ProtocolError::PlatformDeserializationError(format!(
            "proof data contract is in {format}, which protocol version {} does not store",
            platform_version.protocol_version
        ))
        .into());
    }

    // The protocol caps a contract's bytes without compiled document types, those of format
    // version 3 among them, and a compiled contract's bytes under their own, larger cap
    let tagged_compiled = stored_tag == Some(COMPILED_CONTRACT_FORMAT_TAG);
    let max_size = if tagged_compiled {
        platform_version
            .system_limits
            .max_compiled_contract_size
            .map_or(MAX_CONTRACT_DECODE_MEMORY_BYTES, |max_compiled_size| {
                max_compiled_size as usize
            })
    } else {
        contract_versions.max_serialized_size as usize
    };
    if serialized_contract.len() > max_size {
        return Err(ProtocolError::PlatformDeserializationError(format!(
            "serialized proof data contract exceeds the limit of {max_size} bytes for its format"
        ))
        .into());
    }

    let config = PLATFORM_BINCODE_CONFIG.with_limit::<MAX_CONTRACT_DECODE_MEMORY_BYTES>();
    let (serialized_format, consumed) = bincode::borrow_decode_from_slice_untrusted::<
        DataContractInSerializationFormat,
        _,
    >(serialized_contract, config)
    .map_err(|e| {
        ProtocolError::PlatformDeserializationError(format!(
            "unable to deserialize proof data contract within its bounded budget: {e}"
        ))
    })?;

    if consumed != serialized_contract.len() {
        return Err(ProtocolError::PlatformDeserializationError(
            "serialized proof data contract contains trailing bytes".to_string(),
        )
        .into());
    }

    // The gate above read the first byte, and the decoder also reads a format version written
    // in more bytes than one. No node writes one that way. A contract that decoded to format
    // version 2 or 3 without its one-byte format version passed neither the gate on what this
    // protocol version stores nor the cap of its format, and is refused
    let decoded_stored_tag = match &serialized_format {
        DataContractInSerializationFormat::V2(_) => Some(COMPILED_CONTRACT_FORMAT_TAG),
        DataContractInSerializationFormat::V3(_) => Some(DEFINITIONS_CONTRACT_FORMAT_TAG),
        DataContractInSerializationFormat::V0(_) | DataContractInSerializationFormat::V1(_) => None,
    };
    if decoded_stored_tag != stored_tag {
        return Err(ProtocolError::PlatformDeserializationError(
            "proof data contract is in a stored format whose format version is not written \
             as the one byte a node writes"
                .to_string(),
        )
        .into());
    }

    // A contract in format version 0 or 1 was stored before protocol version 15, when no
    // config of version 3 was admitted, so none in state holds one. An item that does is no
    // contract a node stored, and is refused before any document type is built from it,
    // which would read the shared roles the config declares
    if decoded_stored_tag.is_none()
        && matches!(serialized_format.config(), DataContractConfig::V3(_))
    {
        return Err(Error::Proof(ProofError::CorruptedProof(
            "proof data contract in format version 0 or 1 holds a config of version 3, which \
             no node stores"
                .to_string(),
        )));
    }

    // Contract semantics were validated before insertion into authenticated Platform state;
    // proof decoding only reconstructs that stored object, without validation. The bytes are
    // not authenticated yet, so the build is the bounded one. It reads nothing more of a
    // contract of schemas, whose build is as it always was
    DataContract::try_from_unauthenticated_stored_format(serialized_format, platform_version)
        .map_err(|error| match error {
            UnauthenticatedContractError::DefinitionsWalk(error) => {
                Error::Proof(ProofError::CorruptedProof(format!(
                    "proof data contract holds typed definitions no node stores, refused \
                     before any document type is built from them: {error}"
                )))
            }
            error @ UnauthenticatedContractError::IndexListsTooManyProperties { .. } => {
                Error::Proof(ProofError::CorruptedProof(format!(
                    "proof data contract holds an index no registered contract has, so no \
                     node stores it: {error}"
                )))
            }
            error @ UnauthenticatedContractError::BuildsPastCompiledSizeCap { .. } => {
                Error::Proof(ProofError::CorruptedProof(format!(
                    "proof data contract builds larger than any registered contract, so no \
                     node stores it: {error}"
                )))
            }
            UnauthenticatedContractError::Build(error) => Error::from(error),
        })
}

pub(super) fn decode_vote_reference(
    serialized_reference: &[u8],
) -> Result<ContestedDocumentResourceVoteReferenceStorageForm, Error> {
    decode_bounded_vote_reference(serialized_reference)
}

/// A masternode's proved yes/no vote, decoded under the same budget and exact-length rule as a
/// contested vote reference.
pub(super) fn decode_yes_no_vote_reference(
    serialized_reference: &[u8],
) -> Result<YesNoVoteReferenceStorageForm, Error> {
    decode_bounded_vote_reference(serialized_reference)
}

/// An emergency switch's proved status, decoded under the same budget and exact-length rule
/// as a vote reference.
pub(super) fn decode_emergency_switch_status(
    serialized_status: &[u8],
) -> Result<EmergencySwitchStatus, Error> {
    decode_bounded_vote_reference(serialized_status)
}

/// An evonode's proved flip of an emergency switch, decoded under the same budget and
/// exact-length rule as a vote reference.
pub(super) fn decode_emergency_switch_flip(
    serialized_flip: &[u8],
) -> Result<EmergencySwitchFlip, Error> {
    decode_bounded_vote_reference(serialized_flip)
}

fn decode_bounded_vote_reference<T: bincode::de::DecodeUntrusted<()>>(
    serialized_reference: &[u8],
) -> Result<T, Error> {
    if serialized_reference.len() > MAX_VOTE_REFERENCE_DECODE_BYTES {
        return Err(Error::Drive(DriveError::CorruptedSerialization(
            "serialized vote reference exceeds the proof decoding limit".to_string(),
        )));
    }

    let config = PLATFORM_BINCODE_CONFIG.with_limit::<MAX_VOTE_REFERENCE_DECODE_BYTES>();
    let (reference, consumed) = bincode::decode_from_slice_untrusted(serialized_reference, config)
        .map_err(|e| {
            Error::Drive(DriveError::CorruptedSerialization(format!(
                "serialized vote reference is invalid: {e}"
            )))
        })?;

    if consumed != serialized_reference.len() {
        return Err(Error::Drive(DriveError::CorruptedSerialization(
            "serialized vote reference contains trailing bytes".to_string(),
        )));
    }

    Ok(reference)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::test_helpers::held_as_definitions::{
        held_as_definitions, object_of_integers, object_of_objects_of_integers,
        stored_definitions_referring_to_shared,
    };
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::data_contract::config::v3::DataContractConfigGettersV3;
    use dpp::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
    use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
    use dpp::data_contract::document_type::definition::{
        DocumentTypeDefinition, SchemaDefinitions,
    };
    use dpp::data_contract::document_type::permissions::DocumentTypePermissionsGetters;
    use dpp::data_contract::document_type::{ContestedIndexFieldMatch, LazyRegex};
    use dpp::platform_serialization::PLATFORM_BINCODE_CONFIG;
    use dpp::platform_value::{platform_value, Value};
    use dpp::serialization::PlatformSerializableWithPlatformVersion;
    use dpp::tests::fixtures::document_permissions::forum;
    use dpp::tests::fixtures::{get_data_contract_fixture, get_dpns_data_contract_fixture};

    #[test]
    fn rejects_oversized_nested_vote_reference_lengths_without_panicking() {
        // CousinReference with a compact bincode length prefix declaring a
        // 64 MiB outer path and no corresponding elements.
        let hostile_reference = hex::decode("04fd0000000004000000").expect("test bytes");

        let result = std::panic::catch_unwind(|| decode_vote_reference(&hostile_reference));

        assert!(result.is_ok(), "bounded proof decoding must not panic");
        assert!(result.expect("decode result").is_err());
    }

    #[test]
    fn rejects_trailing_vote_reference_bytes() {
        let reference = ContestedDocumentResourceVoteReferenceStorageForm {
            reference_path_type:
                grovedb::element::reference_path::ReferencePathType::SiblingReference(vec![1]),
            identity_vote_times: 1,
        };
        let config = PLATFORM_BINCODE_CONFIG;
        let mut bytes = bincode::encode_to_vec(reference, config).expect("encode reference");
        bytes.push(0);

        assert!(decode_vote_reference(&bytes).is_err());
    }

    #[test]
    fn proof_contract_decoder_requires_exact_consumption() {
        let platform_version = PlatformVersion::latest();
        let contract = get_data_contract_fixture(None, 0, platform_version.protocol_version);
        let mut bytes = contract
            .serialize_to_bytes_with_platform_version(platform_version)
            .expect("serialize contract fixture");
        bytes.push(0);

        assert!(decode_proof_data_contract(&bytes, platform_version).is_err());
    }

    fn version_15() -> &'static PlatformVersion {
        PlatformVersion::get(15).expect("expected protocol version 15")
    }

    /// A stored contract decodes from a proof in each form a node stores one in: with its
    /// schemas and compiled document types, as protocol version 15 stores it and as a contract
    /// held as schemas is stored from protocol version 16, and as its typed definitions alone,
    /// as a contract held as definitions is stored from protocol version 16. The second holds
    /// no compiled document type: each is built from its definition, and the contract decoded
    /// is the one stored, held as definitions, and holds no schema written back for a reader.
    #[test]
    fn should_decode_a_proof_contract_in_each_form_a_node_stores_one_in() {
        let platform_version = PlatformVersion::latest();
        let fixture = get_data_contract_fixture(None, 0, platform_version.protocol_version)
            .data_contract_owned();
        assert!(!fixture.is_held_as_definitions());
        for (contract, storing_version, tag) in [
            (fixture.clone(), version_15(), COMPILED_CONTRACT_FORMAT_TAG),
            (
                fixture.clone(),
                platform_version,
                COMPILED_CONTRACT_FORMAT_TAG,
            ),
            (
                held_as_definitions(&fixture, platform_version),
                platform_version,
                DEFINITIONS_CONTRACT_FORMAT_TAG,
            ),
        ] {
            let mut bytes = contract
                .serialize_to_storage_bytes(storing_version)
                .expect("serialize contract fixture for storage");
            assert_eq!(bytes[0], tag);

            let decoded = decode_proof_data_contract(&bytes, platform_version)
                .expect("decode the stored contract");
            assert_eq!(decoded, contract, "format version {tag}");
            assert!(decoded.declares_the_same_as(&fixture, platform_version));
            assert_eq!(
                decoded == fixture,
                tag == COMPILED_CONTRACT_FORMAT_TAG,
                "format version {tag}"
            );
            assert_eq!(
                decoded.is_held_as_definitions(),
                tag == DEFINITIONS_CONTRACT_FORMAT_TAG
            );
            assert!(!decoded.has_written_back_schema());
            // Stored again, the decoded contract is the bytes it was decoded from
            assert_eq!(
                decoded
                    .serialize_to_storage_bytes(storing_version)
                    .expect("serialize the decoded contract for storage"),
                bytes,
                "format version {tag}"
            );
            bytes.push(0);
            assert!(decode_proof_data_contract(&bytes, platform_version).is_err());
        }
    }

    /// A contract declaring document permissions, and the shared roles its rules name, decodes
    /// from a proof with both, in each form a node stores one in from protocol version 16: held
    /// as schemas, in format version 2 with its document types compiled in form 1, and held as
    /// its typed definitions, in format version 3.
    #[test]
    fn should_decode_a_proof_contract_declaring_permissions_in_each_form_a_node_stores_one_in() {
        let platform_version = PlatformVersion::latest();
        let value = dpp::platform_value::to_value(forum()).expect("the forum converts");
        let contract = DataContract::from_value(value, true, platform_version)
            .expect("the forum parses at the latest protocol version");
        assert!(contract
            .config()
            .roles()
            .is_some_and(|roles| !roles.is_empty()));
        assert!(contract
            .document_types()
            .values()
            .any(|document_type| document_type.as_ref().permissions().is_some()));
        for (stored, tag) in [
            (contract.clone(), COMPILED_CONTRACT_FORMAT_TAG),
            (
                held_as_definitions(&contract, platform_version),
                DEFINITIONS_CONTRACT_FORMAT_TAG,
            ),
        ] {
            let bytes = stored
                .serialize_to_storage_bytes(platform_version)
                .expect("serialize the contract for storage");
            assert_eq!(bytes[0], tag);
            let decoded = decode_proof_data_contract(&bytes, platform_version)
                .expect("decode the stored contract");
            assert_eq!(decoded, stored, "format version {tag}");
            assert_eq!(
                decoded.config().roles(),
                contract.config().roles(),
                "format version {tag}"
            );
            for (name, document_type) in contract.document_types() {
                let decoded_type = decoded
                    .document_type_for_name(name)
                    .expect("the decoded contract holds the type");
                assert_eq!(
                    decoded_type.permissions(),
                    document_type.as_ref().permissions(),
                    "format version {tag}: {name}"
                );
            }
        }
    }

    /// A contract in format version 0 or 1 was stored before protocol version 15, when no
    /// config of version 3 was admitted, so none in state holds one: an item that does is no
    /// contract a node stored, and is refused before a document type is built from it. A
    /// contract in that format with a config of an earlier version decodes.
    #[test]
    fn should_refuse_a_proof_contract_in_format_1_holding_a_config_of_version_3() {
        use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
        use dpp::version::TryIntoPlatformVersioned;

        let platform_version = PlatformVersion::latest();
        let value = dpp::platform_value::to_value(forum()).expect("the forum converts");
        let contract = DataContract::from_value(value, true, platform_version)
            .expect("the forum parses at the latest protocol version");
        let in_format_1: DataContractInSerializationFormat = contract
            .clone()
            .try_into_platform_versioned(platform_version)
            .expect("the contract converts");
        let DataContractInSerializationFormat::V1(in_format_1) = in_format_1 else {
            panic!("the latest version writes the value form of a contract in format 1");
        };
        assert!(in_format_1.config.roles().is_some());
        let bytes = |format: DataContractInSerializationFormat| {
            bincode::encode_to_vec(format, PLATFORM_BINCODE_CONFIG).expect("the contract encodes")
        };

        let refusal = decode_proof_data_contract(
            &bytes(DataContractInSerializationFormat::V1(in_format_1)),
            platform_version,
        )
        .expect_err("a format 1 contract holding a config of version 3 is refused");
        assert!(
            matches!(refusal, Error::Proof(ProofError::CorruptedProof(_))),
            "{refusal:?}"
        );

        // A contract in format 1 with a config of an earlier version decodes as before
        let without_roles: DataContractInSerializationFormat =
            get_data_contract_fixture(None, 0, platform_version.protocol_version)
                .data_contract_owned()
                .try_into_platform_versioned(platform_version)
                .expect("the fixture converts");
        assert!(matches!(
            &without_roles,
            DataContractInSerializationFormat::V1(format) if format.config.roles().is_none()
        ));
        assert!(decode_proof_data_contract(&bytes(without_roles), platform_version).is_ok());
    }

    /// A compiled contract's bytes: its format version, then `len` more bytes
    fn compiled_contract_bytes(len: usize) -> Vec<u8> {
        let mut bytes = vec![0; len + 1];
        bytes[0] = COMPILED_CONTRACT_FORMAT_TAG;
        bytes
    }

    fn refused_for_size(result: Result<DataContract, Error>) -> bool {
        result.is_err_and(|error| error.to_string().contains("exceeds the limit"))
    }

    #[test]
    fn should_bound_a_proof_contract_stored_compiled_by_the_compiled_size_cap() {
        let platform_version = PlatformVersion::latest();
        let over_the_wire_cap =
            platform_version.dpp.contract_versions.max_serialized_size as usize + 1;

        // Over the wire cap, a compiled contract is decoded, here refused as malformed
        let result = decode_proof_data_contract(
            &compiled_contract_bytes(over_the_wire_cap),
            platform_version,
        );
        assert!(result.is_err() && !refused_for_size(result));
        // Over the compiled size cap, it is refused for its size
        assert!(refused_for_size(decode_proof_data_contract(
            &compiled_contract_bytes(
                platform_version
                    .system_limits
                    .max_compiled_contract_size
                    .expect("expected the latest version to cap compiled contracts")
                    as usize
            ),
            platform_version,
        )));
    }

    /// Before protocol version 15 no contract is stored compiled, so a proof's item in that form
    /// is refused before any of it is decoded, whatever its size.
    #[test]
    fn should_refuse_a_proof_contract_stored_compiled_before_protocol_version_15() {
        let platform_version = PlatformVersion::get(14).expect("expected protocol version 14");
        let contract =
            get_dpns_data_contract_fixture(None, 0, PlatformVersion::latest().protocol_version)
                .data_contract_owned();
        let compiled = contract
            .serialize_to_storage_bytes(version_15())
            .expect("serialize the contract for storage");
        assert_eq!(compiled[0], COMPILED_CONTRACT_FORMAT_TAG);

        for bytes in [compiled, compiled_contract_bytes(1)] {
            let error = decode_proof_data_contract(&bytes, platform_version)
                .expect_err("expected the compiled form to be refused");
            assert!(error.to_string().contains("compiled format"), "{error}");
        }
    }

    /// Before protocol version 16 no contract is stored as typed definitions, so a proof's item
    /// in format version 3 is refused before any of it is decoded, as an item in format version
    /// 2 is before protocol version 15; from 16 a contract stored before, with its schemas,
    /// still decodes.
    #[test]
    fn should_refuse_a_proof_contract_stored_as_definitions_before_protocol_version_16() {
        let contract =
            get_dpns_data_contract_fixture(None, 0, PlatformVersion::latest().protocol_version)
                .data_contract_owned();
        let stored = held_as_definitions(&contract, PlatformVersion::latest())
            .serialize_to_storage_bytes(PlatformVersion::latest())
            .expect("serialize the contract for storage");
        assert_eq!(stored[0], DEFINITIONS_CONTRACT_FORMAT_TAG);

        for platform_version in [
            PlatformVersion::get(14).expect("expected protocol version 14"),
            version_15(),
        ] {
            // The stored contract, and bytes that are no contract at all: neither is read
            for bytes in [stored.clone(), vec![DEFINITIONS_CONTRACT_FORMAT_TAG, 0]] {
                let error = decode_proof_data_contract(&bytes, platform_version)
                    .expect_err("expected format version 3 to be refused");
                assert!(
                    error.to_string().contains(&format!(
                        "format version 3, typed definitions, which protocol version {} does \
                         not store",
                        platform_version.protocol_version
                    )),
                    "{error}"
                );
            }
        }
        assert!(decode_proof_data_contract(&stored, PlatformVersion::latest()).is_ok());
        // Held as schemas, the latest version stores it in the format protocol version 15
        // stores it in, its document types compiled in the latest version's form
        let with_schemas = contract
            .serialize_to_storage_bytes(version_15())
            .expect("serialize the contract for storage");
        assert_eq!(with_schemas[0], COMPILED_CONTRACT_FORMAT_TAG);
        let with_schemas_at_latest = contract
            .serialize_to_storage_bytes(PlatformVersion::latest())
            .expect("serialize the contract for storage");
        assert_eq!(with_schemas_at_latest[0], COMPILED_CONTRACT_FORMAT_TAG);
        for stored in [with_schemas, with_schemas_at_latest] {
            assert!(decode_proof_data_contract(&stored, PlatformVersion::latest()).is_ok());
        }
    }

    /// A contract's contested regexes are read back from a proof uncompiled, so decoding a forged
    /// item, which happens before the proof's signature is checked, compiles none of them; each
    /// compiles on its first match. In both stored forms: with its schemas, read back from the
    /// compiled document types, and as its typed definitions, built from them.
    #[test]
    fn should_decode_a_proof_contract_without_compiling_its_contested_regexes() {
        let platform_version = PlatformVersion::latest();
        let fixture = get_dpns_data_contract_fixture(None, 0, platform_version.protocol_version)
            .data_contract_owned();
        for (contract, tag) in [
            (fixture.clone(), COMPILED_CONTRACT_FORMAT_TAG),
            (
                held_as_definitions(&fixture, platform_version),
                DEFINITIONS_CONTRACT_FORMAT_TAG,
            ),
        ] {
            let bytes = contract
                .serialize_to_storage_bytes(platform_version)
                .expect("serialize the contract for storage");
            assert_eq!(bytes[0], tag);

            let decoded =
                decode_proof_data_contract(&bytes, platform_version).expect("decode the contract");
            let regexes: Vec<&LazyRegex> = decoded
                .document_types()
                .values()
                .flat_map(|document_type| document_type.indexes().values())
                .filter_map(|index| index.contested_index.as_ref())
                .flat_map(|contested| contested.field_matches.values())
                .filter_map(|field_match| match field_match {
                    ContestedIndexFieldMatch::Regex(regex) => Some(regex),
                    ContestedIndexFieldMatch::PositiveIntegerMatch(_) => None,
                })
                .collect();
            assert!(
                !regexes.is_empty(),
                "expected DPNS to have a contested regex"
            );
            assert!(regexes.iter().all(|regex| !regex.is_compiled()));

            assert!(regexes[0].is_match("dash"));
            assert!(regexes[0].is_compiled());
        }
    }

    /// The contract of `fixture` as a node stores it held as definitions, format version 3,
    /// with `document_schemas` read as its document definitions and `schema_defs` as its
    /// `$defs` in place of its own.
    fn stored_definitions_with(
        fixture: &DataContract,
        document_schemas: Vec<(&str, Value)>,
        schema_defs: Option<Value>,
    ) -> DataContractInSerializationFormat {
        let platform_version = PlatformVersion::latest();
        let mut format = DataContractInSerializationFormat::try_from_data_contract_for_storage(
            &held_as_definitions(fixture, platform_version),
            platform_version,
        )
        .expect("expected the fixture as it is stored");
        let DataContractInSerializationFormat::V3(v3) = &mut format else {
            panic!("expected a contract held as definitions to be stored as them");
        };
        v3.definitions = schema_defs.map(|defs| {
            SchemaDefinitions::try_from_schema_defs(
                &defs
                    .into_btree_string_map()
                    .expect("expected a map of definitions"),
                platform_version,
            )
            .expect("expected the `$defs` to read as definitions")
        });
        v3.document_definitions = document_schemas
            .into_iter()
            .map(|(name, schema)| {
                (
                    name.to_string(),
                    DocumentTypeDefinition::try_from_schema(&schema, platform_version)
                        .expect("expected the schema to read as a definition"),
                )
            })
            .collect();
        format
    }

    fn encoded(format: &DataContractInSerializationFormat) -> Vec<u8> {
        bincode::encode_to_vec(format, PLATFORM_BINCODE_CONFIG).expect("encode format")
    }

    /// An object of one integer member.
    fn object_of_an_integer() -> Value {
        platform_value!({
            "type": "object",
            "properties": { "v": { "type": "i64", "position": 0 } },
            "additionalProperties": false,
        })
    }

    /// The refusal of a proof contract whose definitions fail the walk: a proof error that
    /// says no document type was built.
    fn refused_by_the_walk(bytes: &[u8]) -> String {
        match decode_proof_data_contract(bytes, PlatformVersion::latest()) {
            Err(Error::Proof(ProofError::CorruptedProof(message))) => {
                assert!(
                    message.contains("refused before any document type is built"),
                    "{message}"
                );
                message
            }
            other => panic!("expected the walk to refuse the proof contract, got {other:?}"),
        }
    }

    /// A contract stored as its typed definitions, with a definition two properties share
    /// through `$defs` each once per document type, decodes from a proof to the contract a
    /// node built from the same definitions: its document types are built from the
    /// definitions, since state holds none compiled.
    #[test]
    fn should_decode_an_honest_proof_contract_stored_as_definitions_to_the_contract_stored() {
        let platform_version = PlatformVersion::latest();
        let fixture = get_data_contract_fixture(None, 0, platform_version.protocol_version)
            .data_contract_owned();
        let format = stored_definitions_with(
            &fixture,
            vec![
                (
                    "first",
                    platform_value!({
                        "type": "object",
                        "properties": { "p": { "$ref": "#/$defs/shared", "position": 0 } },
                        "additionalProperties": false,
                    }),
                ),
                (
                    "second",
                    platform_value!({
                        "type": "object",
                        "properties": {
                            "p": { "$ref": "#/$defs/shared", "position": 0 },
                            "n": { "type": "i64", "position": 1 }
                        },
                        "additionalProperties": false,
                    }),
                ),
            ],
            Some(platform_value!({ "shared": object_of_an_integer() })),
        );
        // What a node holds after registering it, under full validation, and stores
        let registered = DataContract::try_from_platform_versioned(
            format.clone(),
            true,
            &mut vec![],
            platform_version,
        )
        .expect("expected the contract to register");
        assert!(registered.is_held_as_definitions());
        let stored = registered
            .serialize_to_storage_bytes(platform_version)
            .expect("expected the contract to be stored");
        assert_eq!(stored, encoded(&format));
        assert_eq!(stored[0], DEFINITIONS_CONTRACT_FORMAT_TAG);

        let decoded = decode_proof_data_contract(&stored, platform_version)
            .expect("expected the stored contract to decode from a proof");
        assert_eq!(decoded, registered);
        assert!(decoded.is_held_as_definitions());
        assert!(!decoded.has_written_back_schema());
        assert_eq!(decoded.document_types().len(), 2);
    }

    /// A proof's item in format version 3 whose definitions fail the depth, `$ref` cycle and
    /// reference walk is refused by the walk, before any document type is built from it: a
    /// `$ref` to a definition the contract lacks, two definitions that refer to each other,
    /// and one definition a document type reaches through two `$ref`s, which is how a `$defs`
    /// graph makes a build without validation expand. No node stores such a contract, since
    /// registration runs the walk too.
    #[test]
    fn should_refuse_a_proof_contract_whose_definitions_fail_the_walk_before_building_it() {
        let platform_version = PlatformVersion::latest();
        let fixture = get_data_contract_fixture(None, 0, platform_version.protocol_version)
            .data_contract_owned();
        let referring = |name: &str| {
            platform_value!({
                "type": "object",
                "properties": { "p": { "$ref": format!("#/$defs/{name}"), "position": 0 } },
                "additionalProperties": false,
            })
        };

        // A `$ref` to a definition the contract lacks. Built without validation it is
        // refused too, by the build's own error: the refusal here is the walk's, which ran
        // first
        let missing = stored_definitions_with(&fixture, vec![("item", referring("missing"))], None);
        let build_error = DataContract::try_from_platform_versioned(
            missing.clone(),
            false,
            &mut vec![],
            platform_version,
        )
        .expect_err("expected the build to refuse a `$ref` to nothing");
        let refusal = refused_by_the_walk(&encoded(&missing));
        assert!(refusal.contains("invalid ref for max depth"), "{refusal}");
        assert!(
            !build_error
                .to_string()
                .contains("invalid ref for max depth"),
            "{build_error}"
        );

        // Two definitions that refer to each other
        let cycle = stored_definitions_with(
            &fixture,
            vec![("item", referring("a"))],
            Some(platform_value!({ "a": referring("b"), "b": referring("a") })),
        );
        let refusal = refused_by_the_walk(&encoded(&cycle));
        assert!(refusal.contains("contains cycles"), "{refusal}");

        // One definition a document type reaches through two `$ref`s
        let reached_twice = stored_definitions_with(
            &fixture,
            vec![(
                "item",
                platform_value!({
                    "type": "object",
                    "properties": {
                        "p": { "$ref": "#/$defs/shared", "position": 0 },
                        "q": { "$ref": "#/$defs/shared", "position": 1 }
                    },
                    "additionalProperties": false,
                }),
            )],
            Some(platform_value!({ "shared": object_of_an_integer() })),
        );
        let refusal = refused_by_the_walk(&encoded(&reached_twice));
        assert!(refusal.contains("contains cycles"), "{refusal}");

        // Each is what registration refuses, with the same error, so no state holds one
        for format in [missing, cycle, reached_twice] {
            let walk_error = format
                .first_schema_depth_error_for_mempool(platform_version)
                .expect("expected the walk to run")
                .expect("expected the walk to refuse the definitions");
            let registration_error = DataContract::try_from_platform_versioned(
                format.clone(),
                true,
                &mut vec![],
                platform_version,
            )
            .expect_err("expected registration to refuse the definitions");
            assert!(
                registration_error
                    .to_string()
                    .contains(&walk_error.to_string()),
                "registration: {registration_error}, the walk: {walk_error}"
            );
        }
    }

    /// The refusal of a proof contract whose document types build past what a registered
    /// contract compiles to: a proof error naming the bound, with how many document types
    /// were built before the build stopped.
    fn refused_by_the_compiled_size_bound(bytes: &[u8]) -> usize {
        let platform_version = PlatformVersion::latest();
        match decode_proof_data_contract(bytes, platform_version) {
            Err(Error::Proof(ProofError::CorruptedProof(message))) => {
                assert!(
                    message.contains("builds larger than any registered contract"),
                    "{message}"
                );
                assert!(
                    message.contains("document types compile to at least"),
                    "{message}"
                );
            }
            other => panic!("expected the bound to refuse the proof contract, got {other:?}"),
        }
        // The same build, asked directly, says where it stopped
        let (format, _) = bincode::borrow_decode_from_slice_untrusted::<
            DataContractInSerializationFormat,
            _,
        >(bytes, PLATFORM_BINCODE_CONFIG)
        .expect("expected the bytes to decode");
        match DataContract::try_from_unauthenticated_stored_format(format, platform_version) {
            Err(UnauthenticatedContractError::BuildsPastCompiledSizeCap {
                document_types_built,
                compiled_size_floor,
                max_compiled_size,
            }) => {
                assert_eq!(
                    Some(max_compiled_size),
                    platform_version.system_limits.max_compiled_contract_size
                );
                assert!(compiled_size_floor > u64::from(max_compiled_size));
                document_types_built
            }
            other => panic!("expected the bound to refuse the contract, got {other:?}"),
        }
    }

    /// A proof's item within `max_serialized_size` can hold one large definition and many
    /// document types that each refer to it: 600 document types and an object of 2,400
    /// integers are under 50,000 bytes and would build 1.44 million properties. No node
    /// stores such a contract, since registration and Drive hold a contract's compiled
    /// document types to `max_compiled_contract_size`. The decoder passes the walk, since
    /// each document type reaches the definition once, and then stops the build at the first
    /// document type past that cap: after a few of the 600, not all of them.
    #[test]
    fn should_stop_building_a_proof_contract_whose_definitions_expand_past_the_compiled_cap() {
        let platform_version = PlatformVersion::latest();
        let format = stored_definitions_referring_to_shared(
            600,
            object_of_integers(2_400),
            platform_version,
        );
        let bytes = encoded(&format);
        assert_eq!(bytes[0], DEFINITIONS_CONTRACT_FORMAT_TAG);
        assert!(
            bytes.len() < 50_000
                && bytes.len()
                    <= platform_version.dpp.contract_versions.max_serialized_size as usize,
            "{} bytes",
            bytes.len()
        );
        // The walk admits it: the refusal is the bound's
        format
            .ensure_definitions_walk_before_unvalidated_build(platform_version)
            .expect("expected the walk to admit the definitions");

        let document_types_built = refused_by_the_compiled_size_bound(&bytes);
        assert!(
            (1..60).contains(&document_types_built),
            "{document_types_built} document types were built"
        );
    }

    /// A contract registration refuses for what it builds to, 200 document types each
    /// referring to an object of 8 objects of 100 integers, is refused as a proof's item too,
    /// before all of it is built: no node stores it. Registration refuses it before building
    /// it, for what its document types expand to; a proof reader stops building it once its
    /// document types compile past the cap.
    #[test]
    fn should_refuse_a_proof_contract_that_registration_refuses_for_what_it_builds_to() {
        let platform_version = PlatformVersion::latest();
        let format = stored_definitions_referring_to_shared(
            200,
            object_of_objects_of_integers(8, 100),
            platform_version,
        );
        // Registration refuses it before building it
        let refusal = DataContract::try_from_platform_versioned(
            format.clone(),
            true,
            &mut vec![],
            platform_version,
        )
        .expect_err("expected registration to refuse the contract");
        assert!(
            refusal.to_string().contains("document types expand to"),
            "{refusal}"
        );

        let document_types_built = refused_by_the_compiled_size_bound(&encoded(&format));
        assert!(
            (1..200).contains(&document_types_built),
            "{document_types_built} document types were built"
        );
    }

    /// What a shared definition holds is copied into every document type that refers to it,
    /// whatever it is: here one property, an array whose elements are held to a list of 1,000
    /// allowed texts. 1,200 document types referring to it are within `max_serialized_size`
    /// and would build 1,200 copies of the list twice over, in the nested and the flattened
    /// properties of each. The bound counts the bytes a document type's properties are stored
    /// as, the allowed values among them, so the build stops after a few dozen of the 1,200:
    /// a bound that counted a property by its name alone would let all of them through.
    #[test]
    fn should_stop_building_a_proof_contract_whose_shared_allowed_values_expand_past_the_cap() {
        let platform_version = PlatformVersion::latest();
        let allowed: Vec<Value> = (0..1_000)
            .map(|value| Value::Text(format!("allowed{value:04}")))
            .collect();
        let format = stored_definitions_referring_to_shared(
            1_200,
            platform_value!({
                "type": "object",
                "properties": {
                    "tags": {
                        "type": "array",
                        "maxItems": 3,
                        "uniqueItems": true,
                        "items": {
                            "type": "string",
                            "maxLength": 20,
                            "enum": Value::Array(allowed),
                        },
                        "position": 0,
                    },
                },
                "additionalProperties": false,
            }),
            platform_version,
        );
        let bytes = encoded(&format);
        assert!(
            bytes.len() <= platform_version.dpp.contract_versions.max_serialized_size as usize,
            "{} bytes",
            bytes.len()
        );
        // The walk admits it: the refusal is the bound's
        format
            .ensure_definitions_walk_before_unvalidated_build(platform_version)
            .expect("expected the walk to admit the definitions");

        let document_types_built = refused_by_the_compiled_size_bound(&bytes);
        assert!(
            (1..100).contains(&document_types_built),
            "{document_types_built} document types were built"
        );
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

    /// The contested patterns of `contract`.
    fn contested_patterns(contract: &DataContract) -> Vec<&LazyRegex> {
        contract
            .document_types()
            .values()
            .flat_map(|document_type| document_type.indexes().values())
            .filter_map(|index| index.contested_index.as_ref())
            .flat_map(|contested| contested.field_matches.values())
            .filter_map(|field_match| match field_match {
                ContestedIndexFieldMatch::Regex(regex) => Some(regex),
                ContestedIndexFieldMatch::PositiveIntegerMatch(_) => None,
            })
            .collect()
    }

    /// Decoding a proof's contract stored as definitions compiles none of its contested
    /// patterns, not even to check that they compile: a pattern that does not compile is
    /// decoded as it is written, and matches nothing. The build a mempool and a node's state
    /// run on the same definitions compiles each pattern as it reads the index and refuses
    /// this one, so the decode would fail here if it compiled it. No node stores such a
    /// pattern, since registration refuses it; the bytes of a proof are not yet known to be
    /// a node's.
    #[test]
    fn should_decode_a_proof_contract_stored_as_definitions_without_compiling_any_pattern() {
        let platform_version = PlatformVersion::latest();
        let fixture = get_data_contract_fixture(None, 0, platform_version.protocol_version)
            .data_contract_owned();
        let invalid = "(";
        let format = stored_definitions_with(
            &fixture,
            vec![
                ("broken", contested_schema(invalid)),
                ("sound", contested_schema("^[a-z]{3,19}$")),
            ],
            None,
        );
        // The build of a transition's contract and of a node's state compiles the pattern
        let build_error = DataContract::try_from_platform_versioned(
            format.clone(),
            false,
            &mut vec![],
            platform_version,
        )
        .expect_err("expected the build that compiles patterns to refuse the contract");
        assert!(
            build_error
                .to_string()
                .contains("invalid field match regex"),
            "{build_error}"
        );

        let decoded = decode_proof_data_contract(&encoded(&format), platform_version)
            .expect("expected the proof contract to decode with its patterns uncompiled");
        let patterns = contested_patterns(&decoded);
        assert_eq!(patterns.len(), 2);
        assert!(patterns.iter().all(|pattern| !pattern.is_compiled()));
        let broken = patterns
            .iter()
            .find(|pattern| pattern.as_str() == invalid)
            .expect("expected the pattern as it was written");
        assert!(!broken.is_match("anything"));
        assert!(!broken.is_compiled());
        let sound = patterns
            .iter()
            .find(|pattern| pattern.as_str() != invalid)
            .expect("expected the other pattern");
        assert!(sound.is_match("dash"));
        assert!(sound.is_compiled());
    }

    /// A document type of `properties` integers with one index over all of them, in order.
    fn schema_with_an_index_over(properties: usize) -> Value {
        platform_value!({
            "type": "object",
            "properties": Value::Map(
                (0..properties)
                    .map(|position| {
                        (
                            Value::Text(format!("a{position}")),
                            platform_value!({ "type": "i64", "position": position as u64 }),
                        )
                    })
                    .collect(),
            ),
            "indices": [{
                "name": "all",
                "properties": Value::Array(
                    (0..properties)
                        .map(|position| {
                            Value::Map(vec![(
                                Value::Text(format!("a{position}")),
                                Value::Text("asc".to_string()),
                            )])
                        })
                        .collect(),
                ),
            }],
            "additionalProperties": false,
        })
    }

    /// The index structure of a document type is as deep as its longest index, and is built,
    /// compared and dropped by recursion. Registration holds an index to 10 properties; a
    /// proof's item is held to the same before anything is built from it, so an index of
    /// thousands of properties is refused unbuilt, and no index structure is deeper than a
    /// registered contract's. An index of 10 properties, the most a registered contract has,
    /// decodes.
    #[test]
    fn should_refuse_a_proof_contract_whose_index_lists_more_properties_than_a_registered_one() {
        let platform_version = PlatformVersion::latest();
        let fixture = get_data_contract_fixture(None, 0, platform_version.protocol_version)
            .data_contract_owned();

        // The most registration admits: registered, stored and decoded from a proof
        let widest = stored_definitions_with(
            &fixture,
            vec![("item", schema_with_an_index_over(10))],
            None,
        );
        let registered = DataContract::try_from_platform_versioned(
            widest.clone(),
            true,
            &mut vec![],
            platform_version,
        )
        .expect("expected an index of 10 properties to register");
        assert_eq!(
            decode_proof_data_contract(&encoded(&widest), platform_version)
                .expect("expected an index of 10 properties to decode"),
            registered
        );

        for properties in [11, 2_000] {
            let format = stored_definitions_with(
                &fixture,
                vec![("item", schema_with_an_index_over(properties))],
                None,
            );
            // Registration refuses it, so no node stores it
            assert!(DataContract::try_from_platform_versioned(
                format.clone(),
                true,
                &mut vec![],
                platform_version,
            )
            .is_err());
            let bytes = encoded(&format);
            assert!(
                bytes.len() <= platform_version.dpp.contract_versions.max_serialized_size as usize
            );
            match decode_proof_data_contract(&bytes, platform_version) {
                Err(Error::Proof(ProofError::CorruptedProof(message))) => {
                    assert!(
                        message.contains("holds an index no registered contract has")
                            && message.contains(&format!(
                                "the index all of its document type item lists {properties} \
                                 properties, and a registered index lists at most 10"
                            )),
                        "{message}"
                    );
                }
                other => panic!("expected the index to be refused, got {other:?}"),
            }
        }
    }

    /// The number of indexes a document type declares bounds nothing by depth: each adds its
    /// own levels beside the others, and the build of the index structure is linear in them.
    /// A proof's item of 2,000 indexes of one property each, more than registration admits,
    /// is built without validation as any contract of schemas always was, on a test thread's
    /// 2 MiB.
    #[test]
    fn should_decode_a_proof_contract_of_many_indexes_of_one_property_each() {
        let platform_version = PlatformVersion::latest();
        let fixture = get_data_contract_fixture(None, 0, platform_version.protocol_version)
            .data_contract_owned();
        let indexes = 2_000usize;
        let schema = platform_value!({
            "type": "object",
            "properties": Value::Map(
                (0..indexes)
                    .map(|position| {
                        (
                            Value::Text(format!("a{position}")),
                            platform_value!({ "type": "i64", "position": position as u64 }),
                        )
                    })
                    .collect(),
            ),
            "indices": Value::Array(
                (0..indexes)
                    .map(|position| {
                        platform_value!({
                            "name": format!("i{position}"),
                            "properties": [{ format!("a{position}"): "asc" }],
                        })
                    })
                    .collect(),
            ),
            "additionalProperties": false,
        });
        let format = stored_definitions_with(&fixture, vec![("item", schema)], None);
        let bytes = encoded(&format);
        assert!(bytes.len() <= platform_version.dpp.contract_versions.max_serialized_size as usize);
        let decoded = decode_proof_data_contract(&bytes, platform_version)
            .expect("expected the contract to decode");
        assert_eq!(
            decoded
                .document_type_for_name("item")
                .expect("expected the document type")
                .indexes()
                .len(),
            indexes
        );
        // Compared and dropped as any contract is
        assert_eq!(decoded.clone(), decoded);
    }

    /// A contract stored as definitions is held to `max_serialized_size`, the cap of a
    /// contract without compiled document types, and to no larger one: its bytes are the
    /// definitions alone. Just under the cap it decodes; over it, it is refused for its size
    /// before it is decoded, though far under the cap of a compiled contract.
    #[test]
    fn should_bound_a_proof_contract_stored_as_definitions_by_the_serialized_size_cap() {
        use dpp::data_contract::schema::DataContractSchemaMethodsV0;

        let platform_version = PlatformVersion::latest();
        let max_serialized_size =
            platform_version.dpp.contract_versions.max_serialized_size as usize;
        let fixture = get_data_contract_fixture(None, 0, platform_version.protocol_version)
            .data_contract_owned();
        let schema = fixture
            .document_schemas()
            .get("indexedDocument")
            .map(|schema| (*schema).clone())
            .expect("expected the fixture's indexed document type");
        let with_copies = |copies: usize| {
            let mut contract = fixture.clone();
            for copy in 0..copies {
                contract
                    .set_document_schema(
                        &format!("copy{copy}"),
                        schema.clone(),
                        false,
                        &mut vec![],
                        platform_version,
                    )
                    .expect("expected to add a document type");
            }
            let contract = held_as_definitions(&contract, platform_version);
            let bytes = contract
                .serialize_to_storage_bytes(platform_version)
                .expect("expected the contract to be stored");
            (contract, bytes)
        };
        let base = with_copies(0).1.len();
        let per_copy = with_copies(1).1.len() - base;
        let mut copies = (max_serialized_size - base) / per_copy;
        while with_copies(copies).1.len() > max_serialized_size {
            copies -= 1;
        }
        while with_copies(copies + 1).1.len() <= max_serialized_size {
            copies += 1;
        }
        let (contract, bytes) = with_copies(copies);
        assert_eq!(bytes[0], DEFINITIONS_CONTRACT_FORMAT_TAG);
        assert!(bytes.len() > max_serialized_size - 2 * per_copy);
        assert_eq!(
            decode_proof_data_contract(&bytes, platform_version)
                .expect("expected the contract to decode within the cap"),
            contract
        );

        let (_, over) = with_copies(copies + 1);
        assert!(over.len() > max_serialized_size);
        assert!(
            (over.len() as u64)
                < u64::from(
                    platform_version
                        .system_limits
                        .max_compiled_contract_size
                        .expect("expected the latest version to cap compiled contracts")
                )
        );
        assert!(refused_for_size(decode_proof_data_contract(
            &over,
            platform_version
        )));
    }

    /// Every format state has held a contract in still decodes from a proof: 0 and 1 in schema
    /// form, 2 with its schemas and compiled, 3 as its typed definitions alone.
    #[test]
    fn should_decode_a_proof_contract_in_every_stored_format() {
        let platform_version = PlatformVersion::latest();
        let contract = get_data_contract_fixture(None, 0, platform_version.protocol_version)
            .data_contract_owned();
        let in_format = |format_version: u8| {
            let mut version = platform_version.clone();
            version
                .dpp
                .contract_versions
                .contract_serialization_version
                .default_current_version = format_version.into();
            contract
                .serialize_to_bytes_with_platform_version(&version)
                .expect("serialize the contract")
        };
        // Held as schemas, as the fixture is, it is stored with them; held as definitions, as
        // them
        let stored_with_schemas = contract
            .serialize_to_storage_bytes(platform_version)
            .expect("serialize the contract for storage");
        let stored_as_definitions = held_as_definitions(&contract, platform_version)
            .serialize_to_storage_bytes(platform_version)
            .expect("serialize the contract for storage");
        for (format_version, bytes) in [
            (0, in_format(0)),
            (1, in_format(1)),
            (2, stored_with_schemas),
            (3, stored_as_definitions),
        ] {
            assert_eq!(bytes[0], format_version, "format version {format_version}");
            let decoded =
                decode_proof_data_contract(&bytes, platform_version).unwrap_or_else(|error| {
                    panic!("format version {format_version} does not decode: {error}")
                });
            assert_eq!(
                decoded.id(),
                contract.id(),
                "format version {format_version}"
            );
        }
    }

    /// `bytes`, a stored contract whose format version is its first byte, with that format
    /// version written in three bytes instead: the marker 251, then the same number as a
    /// 16-bit integer, most significant byte first, as the platform's encoding reads one.
    fn with_long_format_version(bytes: &[u8]) -> Vec<u8> {
        let mut long = vec![251, 0, bytes[0]];
        long.extend_from_slice(&bytes[1..]);
        long
    }

    /// The decoder reads a format version written in more bytes than one as the same format,
    /// which no node writes. A contract in a format only some protocol versions store, 2 or 3,
    /// written that way is refused: its first byte is not the tag the gate on what the protocol
    /// version stores and the cap of its format are read from.
    #[test]
    fn should_refuse_a_proof_contract_whose_stored_format_version_is_written_in_more_bytes() {
        let platform_version = PlatformVersion::latest();
        let fixture = get_data_contract_fixture(None, 0, platform_version.protocol_version)
            .data_contract_owned();
        for (contract, tag) in [
            (fixture.clone(), COMPILED_CONTRACT_FORMAT_TAG),
            (
                held_as_definitions(&fixture, platform_version),
                DEFINITIONS_CONTRACT_FORMAT_TAG,
            ),
        ] {
            let bytes = contract
                .serialize_to_storage_bytes(platform_version)
                .expect("serialize the contract for storage");
            assert_eq!(bytes[0], tag);
            assert_eq!(
                decode_proof_data_contract(&bytes, platform_version)
                    .expect("expected the stored contract to decode"),
                contract
            );

            let long = with_long_format_version(&bytes);
            assert_eq!(long.len(), bytes.len() + 2);
            assert!(
                long.len() <= platform_version.dpp.contract_versions.max_serialized_size as usize
            );
            // The decoder the function uses reads the same format from them, to the last byte
            let config = PLATFORM_BINCODE_CONFIG.with_limit::<MAX_CONTRACT_DECODE_MEMORY_BYTES>();
            let (expected, _) = bincode::borrow_decode_from_slice_untrusted::<
                DataContractInSerializationFormat,
                _,
            >(&bytes, config)
            .expect("expected the stored bytes to decode");
            let (decoded, consumed) = bincode::borrow_decode_from_slice_untrusted::<
                DataContractInSerializationFormat,
                _,
            >(&long, config)
            .expect("expected the long form to decode");
            assert_eq!(consumed, long.len());
            assert_eq!(decoded, expected, "format version {tag}");
            assert_eq!(
                matches!(decoded, DataContractInSerializationFormat::V2(_)),
                tag == COMPILED_CONTRACT_FORMAT_TAG
            );
            assert_eq!(
                matches!(decoded, DataContractInSerializationFormat::V3(_)),
                tag == DEFINITIONS_CONTRACT_FORMAT_TAG
            );

            let error = decode_proof_data_contract(&long, platform_version)
                .expect_err("expected the long form to be refused");
            assert!(
                error
                    .to_string()
                    .contains("format version is not written as the one byte a node writes"),
                "format version {tag}: {error}"
            );
            // Also where the protocol version stores no contract in that format, which the
            // gate on the first byte did not see
            for earlier in [
                PlatformVersion::get(14).expect("expected protocol version 14"),
                version_15(),
            ] {
                assert!(
                    decode_proof_data_contract(&long, earlier).is_err(),
                    "format version {tag} at protocol version {}",
                    earlier.protocol_version
                );
            }
        }
    }

    /// A contract in schema form, format version 0 or 1, is held to no compiled format's gate
    /// or cap, and its format version written in more bytes than one changes nothing of what
    /// it is held to: it decodes as the same contract.
    #[test]
    fn should_decode_a_proof_contract_in_schema_form_whose_format_version_is_written_in_more_bytes()
    {
        let platform_version = PlatformVersion::latest();
        let contract = get_data_contract_fixture(None, 0, platform_version.protocol_version)
            .data_contract_owned();
        let bytes = contract
            .serialize_to_bytes_with_platform_version(platform_version)
            .expect("serialize the contract");
        assert_eq!(bytes[0], 1);
        let decoded =
            decode_proof_data_contract(&with_long_format_version(&bytes), platform_version)
                .expect("expected the long form of a schema format to decode");
        assert_eq!(
            decoded,
            decode_proof_data_contract(&bytes, platform_version)
                .expect("expected the contract to decode")
        );
    }

    #[test]
    fn proof_contract_decoder_enforces_protocol_wire_size() {
        let platform_version = PlatformVersion::latest();
        let bytes =
            vec![0; platform_version.dpp.contract_versions.max_serialized_size as usize + 1];

        assert!(decode_proof_data_contract(&bytes, platform_version).is_err());
    }

    #[test]
    fn should_decode_a_proof_contract_compiled_up_to_the_compiled_size_cap() {
        use dpp::data_contract::schema::DataContractSchemaMethodsV0;

        let platform_version = PlatformVersion::latest();
        let max_compiled_size = platform_version
            .system_limits
            .max_compiled_contract_size
            .expect("expected the latest version to cap compiled contracts")
            as usize;
        let fixture = get_data_contract_fixture(None, 0, platform_version.protocol_version)
            .data_contract_owned();
        let schema = fixture
            .document_schemas()
            .get("indexedDocument")
            .map(|schema| (*schema).clone())
            .expect("expected the fixture's indexed document type");
        let compiled_size = |contract: &DataContract| {
            contract
                .serialize_to_storage_bytes(platform_version)
                .expect("expected the contract to compile")
                .len()
        };
        let with_copies = |copies: usize| {
            let mut contract = fixture.clone();
            for copy in 0..copies {
                contract
                    .set_document_schema(
                        &format!("copy{copy}"),
                        schema.clone(),
                        false,
                        &mut vec![],
                        platform_version,
                    )
                    .expect("expected to add a document type");
            }
            contract
        };
        // As many copies of a document type as fit the cap
        let base = compiled_size(&fixture);
        let per_copy = compiled_size(&with_copies(1)) - base;
        let mut copies = (max_compiled_size - base) / per_copy;
        let mut contract = with_copies(copies);
        while compiled_size(&contract) > max_compiled_size {
            copies -= 1;
            contract = with_copies(copies);
        }
        let bytes = contract
            .serialize_to_storage_bytes(platform_version)
            .expect("expected the contract to compile");
        assert!(bytes.len() > max_compiled_size - 2 * per_copy);

        assert_eq!(
            decode_proof_data_contract(&bytes, platform_version)
                .expect("expected the contract to decode within the decode budget"),
            contract
        );
    }

    /// A document type of `objects` properties, each an integer or, with `fields`, an object of
    /// that many integers, with an index on each of the first `indices`: as many properties and
    /// indexes per byte as a document type holds, the compiled containers the decode budget
    /// charges most for.
    fn dense_document_schema(
        objects: u32,
        fields: u32,
        indices: u32,
    ) -> dpp::platform_value::Value {
        use dpp::platform_value::{platform_value, Value};

        let properties = Value::Map(
            (0..objects)
                .map(|object| {
                    let property = if fields == 0 {
                        platform_value!({ "type": "i64", "position": object })
                    } else {
                        let nested = Value::Map(
                            (0..fields)
                                .map(|field| {
                                    (
                                        Value::Text(format!("f{field}")),
                                        platform_value!({ "type": "i64", "position": field }),
                                    )
                                })
                                .collect(),
                        );
                        platform_value!({
                            "type": "object",
                            "properties": nested,
                            "additionalProperties": false,
                            "position": object,
                        })
                    };
                    (Value::Text(format!("o{object}")), property)
                })
                .collect(),
        );
        let indices = Value::Array(
            (0..indices)
                .map(|index| {
                    let path = if fields == 0 {
                        format!("o{index}")
                    } else {
                        format!("o{index}.f0")
                    };
                    platform_value!({ "name": format!("i{index}"), "properties": [{ path: "asc" }] })
                })
                .collect(),
        );
        platform_value!({
            "type": "object",
            "properties": properties,
            "indices": indices,
            "additionalProperties": false,
        })
    }

    #[test]
    fn should_decode_a_proof_contract_compiled_up_to_the_cap_in_one_dense_document_type() {
        use dpp::data_contract::schema::DataContractSchemaMethodsV0;

        let platform_version = PlatformVersion::latest();
        let max_compiled_size = platform_version
            .system_limits
            .max_compiled_contract_size
            .expect("expected the latest version to cap compiled contracts")
            as usize;
        let fixture = get_data_contract_fixture(None, 0, platform_version.protocol_version)
            .data_contract_owned();
        let with_dense_type = |objects: u32, fields: u32, indices: u32| {
            let mut contract = fixture.clone();
            contract
                .set_document_schema(
                    "dense",
                    dense_document_schema(objects, fields, indices),
                    false,
                    &mut vec![],
                    platform_version,
                )
                .expect("expected to add the dense document type");
            let bytes = contract
                .serialize_to_storage_bytes(platform_version)
                .expect("expected the contract to compile");
            (contract, bytes)
        };
        // Flat integers with indexes, and objects of nested integers
        for (fields, indices) in [(0, 10), (100, 0)] {
            // Nearly as many properties as fit the cap: scaled by the size they compile to, as
            // longer names and positions make later properties larger
            let first = indices.max(1);
            let base = with_dense_type(first, fields, indices).1.len();
            let mut objects = first + 1_000;
            let (contract, bytes) = loop {
                let (contract, bytes) = with_dense_type(objects, fields, indices);
                if bytes.len() <= max_compiled_size && bytes.len() * 20 >= max_compiled_size * 19 {
                    break (contract, bytes);
                }
                objects = first
                    + ((objects - first) as usize * (max_compiled_size - base) * 49
                        / ((bytes.len() - base) * 50)) as u32;
            };
            assert_eq!(
                decode_proof_data_contract(&bytes, platform_version).unwrap_or_else(|error| {
                    panic!("{objects} objects of {fields} fields do not decode: {error}")
                }),
                contract
            );
        }
    }
}
