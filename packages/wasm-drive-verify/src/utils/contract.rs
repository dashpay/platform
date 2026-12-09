//! The data contract a caller hands a verifier.

use dpp::data_contract::DataContract;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;

/// The contract `contract_bytes` hold, for a verifier that reads a proof with it.
///
/// The bytes are the caller's, most often the answer of a `getDataContract` query, so nothing
/// vouches for them, and the contract is one a node holds, opened again to read a proof with:
/// DPP reopens it (`DataContract::reopen_untrusted`). This crate is built without the rules of
/// registration (`dpp/validation`), and DPP reads accordingly: a contract of JSON schemas
/// with the checks such a build has, as these verifiers always read it, and a contract of
/// typed definitions (format version 3, what a node answers with from protocol version 16),
/// which has none of them without the feature, with the read bounded to the size and the
/// build of a contract a node stores. Which read a format gets is DPP's to say, not this
/// crate's.
// The error is DPP's, as large as it is there, and every caller turns it into a message
#[allow(clippy::result_large_err)]
pub fn data_contract_from_caller_bytes(
    contract_bytes: &[u8],
    platform_version: &PlatformVersion,
) -> Result<DataContract, ProtocolError> {
    DataContract::reopen_untrusted(contract_bytes, platform_version)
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
        PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted,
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

            // An extended document reopens its contract too, with the bytes that follow it,
            // and reads the same answer in this build
            let mut followed = bytes.clone();
            followed.extend_from_slice(b"what follows");
            let (read, consumed) =
                DataContract::reopen_with_bytes_len_untrusted(&followed, platform_version)
                    .unwrap_or_else(|error| {
                        panic!(
                            "protocol version {protocol_version}: the answer is not read: {error}"
                        )
                    });
            assert_eq!(consumed, bytes.len());
            assert_eq!(read, dpns, "protocol version {protocol_version}");

            // Asked for no validation, the reader of untrusted bytes reads it in every build
            let read =
                DataContract::versioned_deserialize_untrusted(&bytes, false, platform_version)
                    .unwrap_or_else(|error| {
                        panic!(
                            "protocol version {protocol_version}: the answer is not read: {error}"
                        )
                    });
            assert_eq!(read, dpns, "protocol version {protocol_version}");
        }
    }

    /// What each reader asked for full validation makes of `bytes`, and what the build that
    /// registers a contract makes of the contract they hold: a contract, or the text of the
    /// refusal.
    fn validated_reads(
        bytes: &[u8],
        format: DataContractInSerializationFormat,
        platform_version: &PlatformVersion,
    ) -> (
        Result<DataContract, String>,
        [Result<DataContract, String>; 3],
    ) {
        let text = |error: ProtocolError| error.to_string();
        (
            DataContract::try_from_platform_versioned(format, true, &mut vec![], platform_version)
                .map_err(text),
            [
                DataContract::versioned_deserialize_untrusted(bytes, true, platform_version)
                    .map_err(text),
                DataContract::versioned_deserialize_with_bytes_len_untrusted(
                    bytes,
                    true,
                    platform_version,
                )
                .map(|(contract, _)| contract)
                .map_err(text),
                DataContract::versioned_limit_deserialize_untrusted(bytes, platform_version)
                    .map_err(text),
            ],
        )
    }

    /// A reader asked for full validation gives a contract of typed definitions what the
    /// build that registers one gives it: the contract where the rules of registration are
    /// compiled, and a refusal as not supported where they are not, as when this crate is
    /// built alone. Full validation means the same in every build. The verifiers reopen the
    /// contract instead, and read the same bytes in either build.
    ///
    /// Which of the two builds this is depends on what is built with the crate (a whole
    /// workspace enables `dpp/validation` for every member), so the registering build is
    /// asked, and each validating reader held to its answer.
    #[test]
    fn should_give_definitions_what_registration_gives_in_every_reader_asked_to_validate() {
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
        // One small document type, so the contract decodes within the limited reader's limit
        definitions
            .document_definitions
            .retain(|name, _| name == "preorder");
        assert_eq!(definitions.document_definitions.len(), 1);
        let bytes = dpp::bincode::encode_to_vec(&format, PLATFORM_BINCODE_CONFIG)
            .expect("expected the contract to encode");

        let reopened = data_contract_from_caller_bytes(&bytes, platform_version)
            .expect("expected the verifiers' reader to read the contract");
        assert!(reopened.document_type_for_name("preorder").is_ok());

        let (registered, read) = validated_reads(&bytes, format, platform_version);
        for read in read {
            assert_eq!(read, registered);
        }
        match registered {
            Ok(registered) => assert_eq!(registered, reopened),
            // A build without the rules of registration: no other refusal is expected of
            // this contract
            Err(refusal) => assert!(
                refusal.contains("only with the `validation` feature"),
                "{refusal}"
            ),
        }
    }

    /// A contract of typed definitions whose key requirement is bound to a document type the
    /// contract does not have is no contract registration admits. No reader asked for full
    /// validation gives it, in any build: it is refused under the rules of registration where
    /// they are compiled, and as not supported where they are not. Reopened, it is refused
    /// where those rules are compiled, and read without them where they are not, as a
    /// contract a node answered with is.
    #[test]
    fn should_never_give_unvalidated_definitions_to_a_reader_asked_to_validate() {
        let platform_version = PlatformVersion::latest();
        let schemas_version = PlatformVersion::get(15).expect("expected protocol version 15");
        let charters =
            load_system_data_contract(SystemDataContract::ModerationCharters, schemas_version)
                .expect("expected the moderation charters contract");
        let with_schemas = bound_to_no_document_type(&answered(&charters, schemas_version));
        // Read without validation, and written as the definitions it declares
        let unvalidated =
            DataContract::versioned_deserialize_untrusted(&with_schemas, false, platform_version)
                .expect("expected the contract to be read without validation");
        // A definition names the type each integer property is stored as
        let named = unvalidated
            .naming_integer_types(platform_version)
            .expect("expected the integer types of the contract to be named");
        let format = DataContractInSerializationFormat::try_from_data_contract_with_definitions(
            &named,
            platform_version,
        )
        .expect("expected the contract as typed definitions");
        let bytes = dpp::bincode::encode_to_vec(&format, PLATFORM_BINCODE_CONFIG)
            .expect("expected the contract to encode");
        assert_eq!(bytes[0], 3);
        // The same contract with the one document type that declares such a requirement:
        // small enough for the reader with a decoding limit of its own to decode it, so
        // that reader is held to the refusal of registration too, and not to its limit
        let mut one_type = format.clone();
        let DataContractInSerializationFormat::V3(definitions) = &mut one_type else {
            panic!("expected a contract of typed definitions");
        };
        definitions
            .document_definitions
            .retain(|name, _| name == "joinRequest");
        assert_eq!(definitions.document_definitions.len(), 1);
        let one_type_bytes = dpp::bincode::encode_to_vec(&one_type, PLATFORM_BINCODE_CONFIG)
            .expect("expected the contract to encode");

        let mut validates = false;
        for (contract, bytes, format, limited_reads_it) in [
            ("the whole contract", &bytes, format, false),
            ("one document type of it", &one_type_bytes, one_type, true),
        ] {
            let (registered, read) = validated_reads(bytes, format, platform_version);
            let refusal = registered.expect_err("expected registration to refuse the contract");
            validates = !refusal.contains("only with the `validation` feature");
            if validates {
                assert!(refusal.contains("boundTo"), "{contract}: {refusal}");
            }
            for (reader, read) in ["whole", "with what follows", "limited"]
                .into_iter()
                .zip(read)
            {
                let read = read.expect_err("expected a reader asked to validate to refuse it");
                // The limited reader refuses the whole contract for its size, before it
                // reads it
                if reader != "limited" || limited_reads_it {
                    assert_eq!(read, refusal, "{contract}, {reader}");
                }
            }
        }

        let reopened = data_contract_from_caller_bytes(&bytes, platform_version);
        if validates {
            let error = reopened.expect_err("expected the contract to be refused when reopened");
            assert!(error.to_string().contains("boundTo"), "{error}");
        } else {
            reopened.expect("expected the contract to be reopened without validation");
        }
    }

    /// `answer`, a contract of JSON schemas as a node answers with it, with every `boundTo`
    /// naming a document type the contract does not have, in a name of the same length.
    fn bound_to_no_document_type(answer: &[u8]) -> Vec<u8> {
        let bound = b"submittedCharter";
        let unbound = b"submittedCharteR";
        let mut edited = answer.to_vec();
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
        edited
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

        let edited = bound_to_no_document_type(&bytes);
        let error = data_contract_from_caller_bytes(&edited, platform_version)
            .expect_err("expected the contract to be refused");
        assert!(error.to_string().contains("boundTo"), "{error}");
    }
}
