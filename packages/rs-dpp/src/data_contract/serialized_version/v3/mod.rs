//! Serialization format version 3: a contract whose document types are carried as their typed
//! definitions ([`DocumentTypeDefinition`]) and whose `$defs` as [`SchemaDefinitions`], where
//! format version 1 carries both as JSON schemas. Every other field is format version 1's.
//!
//! Contract create and update transitions carry this format from protocol version 16, and
//! only it from then: a transition built there converts its contract with
//! [`DataContractInSerializationFormat::try_from_data_contract_for_transition`], which writes
//! it through [`DataContractInSerializationFormat::try_from_data_contract_with_definitions`],
//! and one carrying it is not active before 16. No protocol version stores it, and
//! `contract_serialization_version`, which query responses follow, never names it.
//!
//! [`DataContractInSerializationFormat::try_from_data_contract_for_transition`]: super::DataContractInSerializationFormat::try_from_data_contract_for_transition
//!
//! Its bytes hold each definition to what a definition's own bytes are held to: decoding counts
//! every level of nesting against
//! [`MAX_DEFINITION_DEPTH`](crate::data_contract::document_type::definition::v0::nested::MAX_DEFINITION_DEPTH),
//! and refuses a map of names that names one twice or, where it is sorted, out of order. The
//! untrusted decoders of a contract also hold the whole of a format version 3 contract to the
//! one form it encodes to ([`DataContractInSerializationFormat::ensure_one_form`]).
//!
//! [`DataContractInSerializationFormat::try_from_data_contract_with_definitions`]: super::DataContractInSerializationFormat::try_from_data_contract_with_definitions
//! [`DataContractInSerializationFormat::ensure_one_form`]: super::DataContractInSerializationFormat::ensure_one_form

#[cfg(all(test, feature = "validation", feature = "system_contracts"))]
mod tests;

#[cfg(all(test, feature = "validation", feature = "system_contracts"))]
mod reader_tests;

use super::v1::{deserialize_u16_group_map, deserialize_u16_token_configuration_map};
use crate::block::epoch::EpochIndex;
#[cfg(feature = "json-conversion")]
use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::associated_token::token_configuration::TokenConfiguration;
use crate::data_contract::config::v1::DataContractConfigV1;
use crate::data_contract::config::DataContractConfig;
#[cfg(feature = "json-conversion")]
use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
use crate::data_contract::document_type::definition::{DocumentTypeDefinition, SchemaDefinitions};
#[cfg(feature = "json-conversion")]
use crate::data_contract::errors::DataContractError;
use crate::data_contract::group::Group;
#[cfg(feature = "json-conversion")]
use crate::data_contract::schema::DataContractSchemaMethodsV0;
#[cfg(feature = "json-conversion")]
use crate::data_contract::v0::DataContractV0;
#[cfg(feature = "json-conversion")]
use crate::data_contract::v1::DataContractV1;
#[cfg(feature = "json-conversion")]
use crate::data_contract::DataContract;
use crate::data_contract::{DocumentName, GroupContractPosition, TokenContractPosition};
use crate::identity::TimestampMillis;
use crate::prelude::BlockHeight;
#[cfg(feature = "json-conversion")]
use crate::serialization::json_safe_fields;
#[cfg(feature = "json-conversion")]
use crate::version::PlatformVersion;
#[cfg(feature = "json-conversion")]
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_value::Identifier;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A contract with its document types and `$defs` as typed definitions. See the module
/// documentation.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[serde(rename_all = "camelCase")]
pub struct DataContractInSerializationFormatV3 {
    /// A unique identifier for the data contract.
    pub id: Identifier,

    /// Internal configuration for the contract.
    #[serde(default = "DataContractConfigV1::default_with_version")]
    pub config: DataContractConfig,

    /// The version of this data contract.
    pub version: u32,

    /// The identifier of the contract owner.
    pub owner_id: Identifier,

    /// The definitions the document types refer to (`$defs`), typed.
    pub definitions: Option<SchemaDefinitions>,

    /// The definition of each document type, by name.
    pub document_definitions: BTreeMap<DocumentName, DocumentTypeDefinition>,

    /// The time in milliseconds that the contract was created.
    pub created_at: Option<TimestampMillis>,
    /// The time in milliseconds that the contract was last updated.
    pub updated_at: Option<TimestampMillis>,
    /// The block that the document was created.
    pub created_at_block_height: Option<BlockHeight>,
    /// The block that the contract was last updated
    pub updated_at_block_height: Option<BlockHeight>,
    /// The epoch at which the contract was created.
    pub created_at_epoch: Option<EpochIndex>,
    /// The epoch at which the contract was last updated.
    pub updated_at_epoch: Option<EpochIndex>,

    /// Groups that allow for specific multiparty actions on the contract
    #[serde(default, deserialize_with = "deserialize_u16_group_map")]
    pub groups: BTreeMap<GroupContractPosition, Group>,

    /// The tokens on the contract.
    #[serde(default, deserialize_with = "deserialize_u16_token_configuration_map")]
    pub tokens: BTreeMap<TokenContractPosition, TokenConfiguration>,

    /// The contract's keywords for searching
    #[serde(default)]
    pub keywords: Vec<String>,

    /// The contract's description
    #[serde(default)]
    pub description: Option<String>,
}

#[cfg(feature = "json-conversion")]
impl DataContractInSerializationFormatV3 {
    /// `contract` in format version 3: the fields format version 1 takes from it, its config
    /// lowered to what `platform_version` admits, and each document type's schema and the
    /// contract's `$defs` read as typed definitions
    /// ([`DocumentTypeDefinition::try_from_schema`],
    /// [`SchemaDefinitions::try_from_schema_defs`]). Refuses a config `platform_version` does not
    /// admit, and a schema that does not read as a definition, with the error of the reading,
    /// the document type named.
    pub(in crate::data_contract) fn try_from_data_contract(
        contract: &DataContract,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        contract
            .config()
            .ensure_admitted_by_platform_version(platform_version)?;
        let document_definitions = contract
            .document_types()
            .iter()
            .map(|(name, document_type)| {
                DocumentTypeDefinition::try_from_schema(document_type.schema(), platform_version)
                    .map(|definition| (name.clone(), definition))
                    .map_err(|error| named(&format!("document type {name}"), error))
            })
            .collect::<Result<BTreeMap<_, _>, ProtocolError>>()?;
        let definitions = contract
            .schema_defs()
            .map(|schema_defs| {
                SchemaDefinitions::try_from_schema_defs(schema_defs, platform_version)
            })
            .transpose()
            .map_err(|error| named("`$defs`", error))?;
        let config = contract
            .config()
            .clone()
            .config_valid_for_platform_version(platform_version);
        Ok(match contract {
            DataContract::V0(DataContractV0 {
                id,
                version,
                owner_id,
                ..
            }) => DataContractInSerializationFormatV3 {
                id: *id,
                config,
                version: *version,
                owner_id: *owner_id,
                definitions,
                document_definitions,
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
            },
            DataContract::V1(DataContractV1 {
                id,
                version,
                owner_id,
                created_at,
                updated_at,
                created_at_block_height,
                updated_at_block_height,
                created_at_epoch,
                updated_at_epoch,
                groups,
                tokens,
                keywords,
                description,
                ..
            }) => DataContractInSerializationFormatV3 {
                id: *id,
                config,
                version: *version,
                owner_id: *owner_id,
                definitions,
                document_definitions,
                created_at: *created_at,
                updated_at: *updated_at,
                created_at_block_height: *created_at_block_height,
                updated_at_block_height: *updated_at_block_height,
                created_at_epoch: *created_at_epoch,
                updated_at_epoch: *updated_at_epoch,
                groups: groups.clone(),
                tokens: tokens.clone(),
                keywords: keywords.clone(),
                description: description.clone(),
            },
        })
    }
}

/// `error`, of reading the schema of `what`, saying which schema it was.
#[cfg(feature = "json-conversion")]
fn named(what: &str, error: ProtocolError) -> ProtocolError {
    match error {
        ProtocolError::DataContractError(DataContractError::InvalidContractStructure(message)) => {
            ProtocolError::DataContractError(DataContractError::InvalidContractStructure(format!(
                "{what}: {message}"
            )))
        }
        error => error,
    }
}
