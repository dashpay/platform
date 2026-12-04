//! The data contract a caller hands a verifier.

use dpp::data_contract::DataContract;
use dpp::serialization::PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;

/// The contract `contract_bytes` hold, for a verifier that reads a proof with it.
///
/// The bytes are the caller's, most often the answer of a `getDataContract` query, so nothing
/// vouches for them: they are read with the reader for such bytes, which holds a contract of
/// typed definitions (format version 3, what a node answers with from protocol version 16) to
/// the size and to the bounds of a contract a node stores, and reads a contract of JSON
/// schemas from its schemas. The rules of registration are not applied: a verifier only needs
/// the document types the contract declares, and this crate is built without them
/// (`dpp/validation`), where a contract of typed definitions cannot be read under them at
/// all.
// The error is DPP's, as large as it is there, and every caller turns it into a message
#[allow(clippy::result_large_err)]
pub fn data_contract_from_caller_bytes(
    contract_bytes: &[u8],
    platform_version: &PlatformVersion,
) -> Result<DataContract, ProtocolError> {
    DataContract::versioned_deserialize_untrusted(contract_bytes, false, platform_version)
}

#[cfg(test)]
mod tests {
    use super::data_contract_from_caller_bytes;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::data_contract::DataContract;
    use dpp::serialization::PlatformSerializableWithPlatformVersion;
    use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use dpp::version::PlatformVersion;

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
        }
    }
}
