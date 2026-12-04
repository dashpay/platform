//! The data contract a caller hands a verifier.

use dpp::data_contract::DataContract;
use dpp::serialization::PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;

/// The contract `contract_bytes` hold, for a verifier that reads a proof with it.
///
/// The bytes are the caller's, most often the answer of a `getDataContract` query, so nothing
/// vouches for them, and they are read by DPP's reader for such bytes, asked for full
/// validation as these verifiers always asked. This crate is built without the rules of
/// registration (`dpp/validation`), and DPP reads accordingly: a contract of JSON schemas
/// with the checks such a build has, as before, and a contract of typed definitions (format
/// version 3, what a node answers with from protocol version 16), which has none of them
/// without the feature, with the read bounded to the size and the build of a contract a node
/// stores. Which read a format gets is DPP's to say, not this crate's.
// The error is DPP's, as large as it is there, and every caller turns it into a message
#[allow(clippy::result_large_err)]
pub fn data_contract_from_caller_bytes(
    contract_bytes: &[u8],
    platform_version: &PlatformVersion,
) -> Result<DataContract, ProtocolError> {
    DataContract::versioned_deserialize_untrusted(contract_bytes, true, platform_version)
}

#[cfg(test)]
mod tests {
    use super::data_contract_from_caller_bytes;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
    use dpp::data_contract::DataContract;
    use dpp::platform_serialization::PLATFORM_BINCODE_CONFIG;
    use dpp::serialization::{
        PlatformDeserializableWithBytesLenFromVersionedStructureUntrusted,
        PlatformLimitDeserializableFromVersionedStructureUntrusted,
        PlatformSerializableWithPlatformVersion,
    };
    use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use dpp::version::PlatformVersion;
    use dpp::ProtocolError;

    /// The bytes a node answers a `getDataContract` query with, at the protocol version given.
    fn answered(contract: &DataContract, platform_version: &PlatformVersion) -> Vec<u8> {
        contract
            .serialize_to_bytes_with_platform_version(platform_version)
            .expect("expected the contract in the format clients are given")
    }

    /// From protocol version 16 a node answers with a contract's typed definitions (format
    /// version 3). A verifier reads that answer, in the build this crate ships, as the
    /// contract with its document types, and reads the answer of protocol version 15, which
    /// holds JSON schemas, as before.
    #[test]
    fn should_read_the_contract_a_node_answers_with_at_each_protocol_version() {
        for (protocol_version, format) in [(15, 1), (16, 3)] {
            let platform_version =
                PlatformVersion::get(protocol_version).expect("expected the protocol version");
            let dpns = load_system_data_contract(SystemDataContract::DPNS, platform_version)
                .expect("expected the DPNS contract");
            let bytes = answered(&dpns, platform_version);
            assert_eq!(bytes[0], format, "protocol version {protocol_version}");

            let read =
                data_contract_from_caller_bytes(&bytes, platform_version).unwrap_or_else(|error| {
                    panic!("protocol version {protocol_version}: the answer is not read: {error}")
                });
            assert_eq!(read.id(), dpns.id());
            assert_eq!(
                read.is_held_as_definitions(),
                protocol_version == 16,
                "protocol version {protocol_version}"
            );
            assert!(read.document_type_for_name("domain").is_ok());
            assert_eq!(read, dpns, "protocol version {protocol_version}");

            // The reader an extended document reads its contract with asks for full
            // validation too, and reads the same answer in this build
            let (read, consumed) = DataContract::versioned_deserialize_with_bytes_len_untrusted(
                &bytes,
                true,
                platform_version,
            )
            .unwrap_or_else(|error| {
                panic!("protocol version {protocol_version}: the answer is not read: {error}")
            });
            assert_eq!(consumed, bytes.len());
            assert_eq!(read, dpns, "protocol version {protocol_version}");
        }
    }

    /// The reader with a decoding limit of its own promises its callers validation. In this
    /// build, which has no rule of registration for a contract of typed definitions, it
    /// refuses one as not supported, where the reader these verifiers use reads the same
    /// bytes without validation.
    #[test]
    fn should_refuse_definitions_in_the_reader_that_promises_validation() {
        let platform_version = PlatformVersion::latest();
        let dpns = load_system_data_contract(SystemDataContract::DPNS, platform_version)
            .expect("expected the DPNS contract");
        let mut format = DataContractInSerializationFormat::try_from_data_contract_for_client(
            &dpns,
            platform_version,
        )
        .expect("expected the contract in the format clients are given");
        let DataContractInSerializationFormat::V3(definitions) = &mut format else {
            panic!("expected a contract of typed definitions");
        };
        // One small document type, so the contract decodes within that reader's limit
        definitions
            .document_definitions
            .retain(|name, _| name == "preorder");
        assert_eq!(definitions.document_definitions.len(), 1);
        let bytes = dpp::bincode::encode_to_vec(&format, PLATFORM_BINCODE_CONFIG)
            .expect("expected the contract to encode");

        let read = data_contract_from_caller_bytes(&bytes, platform_version)
            .expect("expected the verifiers' reader to read the contract");
        assert!(read.document_type_for_name("preorder").is_ok());
        let error = DataContract::versioned_limit_deserialize_untrusted(&bytes, platform_version)
            .expect_err("expected the reader that promises validation to refuse the contract");
        assert!(matches!(error, ProtocolError::NotSupported(_)), "{error}");
    }

    /// A contract of JSON schemas is still read with the checks a build without the rules of
    /// registration has under full validation: a key requirement bound to a document type the
    /// contract does not have is refused before any proof is read, as it was.
    #[test]
    fn should_keep_refusing_a_contract_of_schemas_a_validated_read_refused() {
        let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
        let charters =
            load_system_data_contract(SystemDataContract::ModerationCharters, platform_version)
                .expect("expected the moderation charters contract");
        let bytes = answered(&charters, platform_version);
        assert_eq!(bytes[0], 1);
        data_contract_from_caller_bytes(&bytes, platform_version)
            .expect("expected the contract as answered to be read");

        // Every `boundTo` of the contract now names a document type it does not have, in a
        // name of the same length
        let bound = b"submittedCharter";
        let unbound = b"submittedCharteR";
        let mut edited = bytes.clone();
        let mut replaced = 0;
        let mut at = 0;
        while at + bound.len() <= edited.len() {
            // The key requirement's value, not the document type's own name: it follows the
            // key `boundTo` and its one length byte
            if &edited[at..at + bound.len()] == bound
                && at >= 9
                && &edited[at - 9..at - 2] == b"boundTo"
            {
                edited[at..at + bound.len()].copy_from_slice(unbound);
                replaced += 1;
            }
            at += 1;
        }
        assert!(replaced > 0, "expected a key requirement bound to the type");
        let error = data_contract_from_caller_bytes(&edited, platform_version)
            .expect_err("expected the contract to be refused");
        assert!(error.to_string().contains("boundTo"), "{error}");
    }
}
