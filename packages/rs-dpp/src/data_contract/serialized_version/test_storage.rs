//! For tests: a contract as protocol version 16 stored it before contracts were stored as
//! typed definitions, and a stored contract read back as a node reads its state.
//!
//! Before format version 4, protocol version 16 stored a contract registered from definitions
//! in format version 2: the schemas its definitions write back to, with each document type
//! compiled. That is the oracle the stored format of definitions is held to: what a contract
//! loaded from format version 4 does, one loaded from the format version 2 of the same
//! contract did.

use crate::data_contract::serialized_version::v2::DataContractInSerializationFormatV2;
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
use crate::data_contract::DataContract;
use crate::serialization::PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_serialization::PLATFORM_BINCODE_CONFIG;

/// The bytes of `contract` in format version 2: each document type holding the schema its
/// definition writes back to, the contract the `$defs` its definitions write back to, and
/// each document type compiled from them.
pub(crate) fn schema_storage_bytes(
    contract: &DataContract,
    platform_version: &PlatformVersion,
) -> Result<Vec<u8>, ProtocolError> {
    let schema_holding = contract.clone().into_schema_holding();
    let format = DataContractInSerializationFormat::V2(
        DataContractInSerializationFormatV2::try_from_data_contract(
            &schema_holding,
            platform_version,
        )?,
    );
    bincode::encode_to_vec(format, PLATFORM_BINCODE_CONFIG)
        .map_err(|error| ProtocolError::PlatformSerializationError(error.to_string()))
}

/// The contract `bytes` hold, read as Drive reads its own state: without validation, its
/// document types read back from their compiled forms.
pub(crate) fn loaded_from_storage(
    bytes: &[u8],
    platform_version: &PlatformVersion,
) -> Result<DataContract, ProtocolError> {
    DataContract::versioned_deserialize_trusted(bytes, false, platform_version)
}
