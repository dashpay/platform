use crate::data_contract::accessors::v0::DataContractV0Setters;
#[cfg(feature = "json-conversion")]
use crate::data_contract::config::DataContractConfig;
#[cfg(feature = "json-conversion")]
use crate::data_contract::conversion::json::DataContractJsonConversionMethodsV0;
#[cfg(any(feature = "state-transitions", feature = "factories"))]
use crate::data_contract::created_data_contract::v0::CreatedDataContractV0;
#[cfg(any(feature = "state-transitions", feature = "factories"))]
use crate::data_contract::created_data_contract::CreatedDataContract;
use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
use crate::data_contract::document_type::DocumentTypeRef;
use crate::document::{Document, DocumentV0};
use crate::prelude::{DataContract, IdentityNonce};
#[cfg(feature = "data-contract-cbor-conversion")]
use crate::util::cbor_serializer::serializable_value_to_cbor;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_value::{Identifier, ReplacementType};
use std::fs::File;
use std::io::BufReader;
use std::path::Path;

/// Reads a JSON file and converts it to serde_value.
#[cfg(feature = "json-conversion")]
pub fn json_document_to_json_value(
    path: impl AsRef<Path>,
) -> Result<serde_json::Value, ProtocolError> {
    let file = File::open(path.as_ref()).map_err(|_| {
        ProtocolError::FileNotFound(format!(
            "file not found at path {}",
            path.as_ref().to_str().unwrap()
        ))
    })?;

    let reader = BufReader::new(file);
    serde_json::from_reader(reader)
        .map_err(|_| ProtocolError::DecodingError("error decoding value from document".to_string()))
}

/// Reads a JSON file and converts it to serde_value.
pub fn json_document_to_platform_value(
    path: impl AsRef<Path>,
) -> Result<platform_value::Value, ProtocolError> {
    let file = File::open(path.as_ref()).map_err(|_| {
        ProtocolError::FileNotFound(format!(
            "file not found at path {}",
            path.as_ref().to_str().unwrap()
        ))
    })?;

    let reader = BufReader::new(file);
    serde_json::from_reader(reader)
        .map_err(|_| ProtocolError::DecodingError("error decoding value from document".to_string()))
}

/// Reads a JSON file and converts it to CBOR.
#[cfg(feature = "data-contract-cbor-conversion")]
pub fn json_document_to_cbor(
    path: impl AsRef<Path>,
    protocol_version: Option<u32>,
) -> Result<Vec<u8>, ProtocolError> {
    let json = json_document_to_json_value(path)?;
    serializable_value_to_cbor(&json, protocol_version)
}

/// Reads a JSON file and converts it a contract: the contract a client of `platform_version`
/// writes, each integer property naming the type it is stored as from protocol version 16
/// ([`written_for_protocol_version`]).
#[cfg(feature = "json-conversion")]
pub fn json_document_to_contract(
    path: impl AsRef<Path>,
    full_validation: bool,
    platform_version: &PlatformVersion,
) -> Result<DataContract, ProtocolError> {
    let contract = json_document_to_contract_as_written(path, full_validation, platform_version)?;

    // From protocol version 16 a contract names the type each integer property is stored as
    written_for_protocol_version(contract, platform_version)
}

/// The contract a JSON file holds, its schemas as the file writes them.
#[cfg(feature = "json-conversion")]
fn json_document_to_contract_as_written(
    path: impl AsRef<Path>,
    full_validation: bool,
    platform_version: &PlatformVersion,
) -> Result<DataContract, ProtocolError> {
    let value = json_document_to_json_value(path)?;

    if full_validation {
        DataContract::from_json(value, true, platform_version)
    } else {
        // Non-validating path: deserialize the platform-version-agnostic
        // serialization format (which handles both V0/V1 wire shapes via
        // `$formatVersion`), then dispatch on the caller-provided
        // `platform_version` to pick the DataContract variant. We avoid
        // `serde_json::from_value::<DataContract>` here because that path
        // ignores the caller pv and uses the process-global current/latest.
        let format: crate::data_contract::serialized_version::DataContractInSerializationFormat =
            serde_json::from_value(value)
                .map_err(|e| ProtocolError::DecodingError(e.to_string()))?;
        DataContract::try_from_platform_versioned(format, false, &mut vec![], platform_version)
    }
}

#[cfg(all(
    any(feature = "state-transitions", feature = "factories"),
    feature = "json-conversion"
))]
/// Reads a JSON file and converts it a contract.
pub fn json_document_to_created_contract(
    path: impl AsRef<Path>,
    identity_nonce: IdentityNonce,
    full_validation: bool,
    platform_version: &PlatformVersion,
) -> Result<CreatedDataContract, ProtocolError> {
    let mut data_contract =
        json_document_to_contract_as_written(path, full_validation, platform_version)?;

    // JSON fixtures typically lack a config field, so they deserialize with V0 config default.
    // Set config to the platform version default to match what the factory would produce,
    // ensuring the contract passes config min_version validation during state transition processing.
    data_contract.set_config(DataContractConfig::default_for_version(platform_version)?);

    // The fixtures serve every protocol version, and say `"type": "integer"` as the ones
    // below 16 read it. A contract a client registers from protocol version 16 names the type
    // each integer property is stored as: the type the fixture's bounds give under the config
    // the transition carries, which a node read off them before
    let data_contract = written_for_protocol_version(data_contract, platform_version)?;

    Ok(CreatedDataContractV0 {
        data_contract,
        identity_nonce,
    }
    .into())
}

/// `contract`, built from a fixture's schemas, as a client of `platform_version` writes it to
/// register or update it. A fixture's schemas say `"type": "integer"` and leave the type to
/// their bounds, as every protocol version below 16 reads them; from protocol version 16 a
/// contract names the type each integer property is stored as, and one that does not is
/// refused where its transition is built. The names are the types the contract stores its
/// integer properties as under its config ([`DataContract::naming_integer_types`]), so the
/// document types a node builds from the transition are the ones it built before. Below
/// protocol version 16, where a name is no type, the contract is returned as it is.
#[cfg(feature = "json-conversion")]
pub fn written_for_protocol_version(
    contract: DataContract,
    platform_version: &PlatformVersion,
) -> Result<DataContract, ProtocolError> {
    if platform_version
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .integer_type_names
        .is_none()
    {
        return Ok(contract);
    }
    contract.naming_integer_types(platform_version)
}

/// Reads a JSON file and converts it a document.
#[cfg(feature = "json-conversion")]
pub fn json_document_to_contract_with_ids(
    path: impl AsRef<Path>,
    id: Option<Identifier>,
    owner_id: Option<Identifier>,
    full_validation: bool,
    platform_version: &PlatformVersion,
) -> Result<DataContract, ProtocolError> {
    let value = json_document_to_json_value(path)?;

    let mut contract = DataContract::from_json(value, full_validation, platform_version)?;

    if let Some(id) = id {
        contract.set_id(id);
    }

    if let Some(owner_id) = owner_id {
        contract.set_owner_id(owner_id);
    }

    // From protocol version 16 a contract names the type each integer property is stored as
    written_for_protocol_version(contract, platform_version)
}

/// Reads a JSON file and converts it a document.
pub fn json_document_to_document(
    path: impl AsRef<Path>,
    owner_id: Option<Identifier>,
    document_type: DocumentTypeRef,
    _platform_version: &PlatformVersion,
) -> Result<Document, ProtocolError> {
    let mut data = json_document_to_platform_value(path)?;

    if let Some(owner_id) = owner_id {
        data.set_value(
            "$ownerId",
            platform_value::Value::Identifier(owner_id.into_buffer()),
        )?;
    }

    let mut document: DocumentV0 = DocumentV0 {
        contract_version: None,
        id: data.remove_identifier("$id")?,
        owner_id: data.remove_identifier("$ownerId")?,
        properties: Default::default(),
        revision: data.remove_optional_integer("$revision")?,
        created_at: data.remove_optional_integer("$createdAt")?,
        updated_at: data.remove_optional_integer("$updatedAt")?,
        transferred_at: data.remove_optional_integer("$transferredAt")?,
        created_at_block_height: data.remove_optional_integer("$createdAtBlockHeight")?,
        updated_at_block_height: data.remove_optional_integer("$updatedAtBlockHeight")?,
        transferred_at_block_height: data.remove_optional_integer("$transferredAtBlockHeight")?,
        created_at_core_block_height: data.remove_optional_integer("$createdAtCoreBlockHeight")?,
        updated_at_core_block_height: data.remove_optional_integer("$updatedAtCoreBlockHeight")?,
        transferred_at_core_block_height: data
            .remove_optional_integer("$transferredAtCoreBlockHeight")?,
        creator_id: data.remove_optional_identifier("$creatorId")?,
        moderated_at: None,
        moderated_by: None,
        editor_id: None,
    };

    data.replace_at_paths(
        document_type.identifier_paths().iter().map(|s| s.as_str()),
        ReplacementType::Identifier,
    )?;

    data.replace_at_paths(
        document_type.binary_paths().iter().map(|s| s.as_str()),
        ReplacementType::BinaryBytes,
    )?;

    document.properties = data
        .into_btree_string_map()
        .map_err(ProtocolError::ValueError)?;

    Ok(document.into())
}
