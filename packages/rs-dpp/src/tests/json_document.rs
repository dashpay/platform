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
#[cfg(feature = "json-conversion")]
use serde_json::Value as JsonValue;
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

/// Reads a JSON file and converts it a contract.
#[cfg(feature = "json-conversion")]
pub fn json_document_to_contract(
    path: impl AsRef<Path>,
    full_validation: bool,
    platform_version: &PlatformVersion,
) -> Result<DataContract, ProtocolError> {
    let mut value = json_document_to_json_value(path)?;

    if full_validation {
        DataContract::from_json(value, true, platform_version)
    } else {
        write_as_a_contract_stored_as_definitions(&mut value, platform_version);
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
    let mut data_contract = json_document_to_contract(path, full_validation, platform_version)?;

    // JSON fixtures typically lack a config field, so they deserialize with V0 config default.
    // Set config to the platform version default to match what the factory would produce,
    // ensuring the contract passes config min_version validation during state transition processing.
    data_contract.set_config(DataContractConfig::default_for_version(platform_version)?);

    Ok(CreatedDataContractV0 {
        data_contract,
        identity_nonce,
    }
    .into())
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
    let mut value = json_document_to_json_value(path)?;
    if !full_validation {
        write_as_a_contract_stored_as_definitions(&mut value, platform_version);
    }

    let mut contract = DataContract::from_json(value, full_validation, platform_version)?;

    if let Some(id) = id {
        contract.set_id(id);
    }

    if let Some(owner_id) = owner_id {
        contract.set_owner_id(owner_id);
    }

    Ok(contract)
}

/// Writes a fixture contract read without validation as one a node can store where contracts
/// are stored as typed definitions (`contract_storage_serialization_version` 4, from protocol
/// version 16). Some fixtures predate rules every registered contract meets, and declare what
/// reads as no definition:
///
/// * an index without a `name`, which every document meta-schema requires. The parser names it
///   after its properties and their directions; it is given that name here, so the document
///   type parsed is the same one.
/// * a `position` on a document type, where only a property has one. No parser reads it, and
///   it is removed.
/// * a document type without its `type`, which is `object` for every document type. No parser
///   reads another, and it is written.
///
/// Before that version the fixture is read as it is written, so what earlier protocol versions
/// store of it does not change.
#[cfg(feature = "json-conversion")]
fn write_as_a_contract_stored_as_definitions(
    contract: &mut JsonValue,
    platform_version: &PlatformVersion,
) {
    if platform_version
        .dpp
        .contract_versions
        .contract_storage_serialization_version
        < 4
    {
        return;
    }
    let Some(document_schemas) = contract
        .get_mut("documentSchemas")
        .and_then(JsonValue::as_object_mut)
    else {
        return;
    };
    for schema in document_schemas.values_mut() {
        let Some(schema) = schema.as_object_mut() else {
            continue;
        };
        schema.remove("position");
        schema
            .entry("type")
            .or_insert_with(|| JsonValue::String("object".to_string()));
        let Some(indices) = schema.get_mut("indices").and_then(JsonValue::as_array_mut) else {
            continue;
        };
        for index in indices {
            let Some(index) = index.as_object_mut() else {
                continue;
            };
            if index.contains_key("name") {
                continue;
            }
            // As `Index::try_from` names an index declared without a name
            let properties: Vec<String> = index
                .get("properties")
                .and_then(JsonValue::as_array)
                .into_iter()
                .flatten()
                .filter_map(JsonValue::as_object)
                .flat_map(|property| property.iter())
                .map(|(name, direction)| {
                    format!(
                        "{name}_{}",
                        if direction == "desc" { "desc" } else { "asc" }
                    )
                })
                .collect();
            let name = if properties.is_empty() {
                "index".to_string()
            } else {
                properties.join("|")
            };
            index.insert("name".to_string(), JsonValue::String(name));
        }
    }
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
