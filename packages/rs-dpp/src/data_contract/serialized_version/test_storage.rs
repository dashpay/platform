//! For tests: a contract as protocol version 16 stored it before contracts were stored as
//! typed definitions, a stored contract read back as a node reads its state, and a contract
//! built from JSON schemas, held as schemas.
//!
//! Before format version 4, protocol version 16 stored a contract registered from definitions
//! in format version 2: the schemas its definitions write back to, with each document type
//! compiled. That is the oracle the stored format of definitions is held to: what a contract
//! loaded from format version 4 does, one loaded from the format version 2 of the same
//! contract did.

use crate::data_contract::config::DataContractConfig;
use crate::data_contract::serialized_version::v1::DataContractInSerializationFormatV1;
use crate::data_contract::serialized_version::v2::DataContractInSerializationFormatV2;
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
use crate::data_contract::DataContract;
use crate::serialization::PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_serialization::PLATFORM_BINCODE_CONFIG;
use platform_value::{Identifier, Value};
use serde_json::Value as JsonValue;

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

/// A contract of the document types `schemas`, a map of names to JSON schemas, and the `$defs`
/// `schema_defs`, at `version`, built from its schemas at the latest protocol version: as a
/// client builds a contract from JSON (`full_validation` on), or as a node reads a contract
/// stored with its schemas (off), where what it declares need not register. It holds its
/// schemas. Two contracts of one `seed` have one id and one owner.
pub(crate) fn contract_of_schemas(
    seed: u8,
    version: u32,
    schemas: JsonValue,
    schema_defs: Option<JsonValue>,
    full_validation: bool,
) -> Result<DataContract, ProtocolError> {
    let platform_version = PlatformVersion::latest();
    let format = DataContractInSerializationFormatV1 {
        id: Identifier::new([seed; 32]),
        config: DataContractConfig::default_for_version(platform_version)?,
        version,
        owner_id: Identifier::new([seed.wrapping_add(1); 32]),
        schema_defs: schema_defs
            .map(|defs| Value::from(defs).into_btree_string_map())
            .transpose()?,
        document_schemas: Value::from(schemas).into_btree_string_map()?,
        created_at: None,
        updated_at: None,
        created_at_block_height: None,
        updated_at_block_height: None,
        created_at_epoch: None,
        updated_at_epoch: None,
        groups: Default::default(),
        tokens: Default::default(),
        keywords: Default::default(),
        description: None,
    };
    DataContract::try_from_platform_versioned(
        format.into(),
        full_validation,
        &mut vec![],
        platform_version,
    )
}
