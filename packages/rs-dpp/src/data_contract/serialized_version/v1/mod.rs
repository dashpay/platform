use crate::data_contract::config::v1::DataContractConfigV1;
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
use crate::data_contract::document_type::HeldSchemaDefs;

use crate::block::epoch::EpochIndex;
use crate::data_contract::associated_token::token_configuration::TokenConfiguration;
use crate::data_contract::group::Group;
use crate::data_contract::v0::DataContractV0;
use crate::data_contract::v1::DataContractV1;
use crate::data_contract::{
    DataContract, DefinitionName, DocumentName, GroupContractPosition, TokenContractPosition,
};
use crate::identity::TimestampMillis;
use crate::prelude::BlockHeight;
#[cfg(feature = "json-conversion")]
use crate::serialization::json_safe_fields;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_value::{Identifier, Value};
use platform_version::version::PlatformVersion;
use platform_version::FromPlatformVersioned;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[serde(rename_all = "camelCase")]
pub struct DataContractInSerializationFormatV1 {
    /// A unique identifier for the data contract.
    pub id: Identifier,

    /// Internal configuration for the contract.
    #[serde(default = "DataContractConfigV1::default_with_version")]
    pub config: DataContractConfig,

    /// The version of this data contract.
    pub version: u32,

    /// The identifier of the contract owner.
    pub owner_id: Identifier,

    /// Shared subschemas to reuse across documents as $defs object
    pub schema_defs: Option<BTreeMap<DefinitionName, Value>>,

    /// Document JSON Schemas per type
    pub document_schemas: BTreeMap<DocumentName, Value>,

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

pub(super) fn deserialize_u16_group_map<'de, D>(
    deserializer: D,
) -> Result<BTreeMap<GroupContractPosition, Group>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let map: BTreeMap<String, Group> = BTreeMap::deserialize(deserializer)?;
    map.into_iter()
        .map(|(k, v)| {
            k.parse::<GroupContractPosition>()
                .map_err(serde::de::Error::custom)
                .map(|key| (key, v))
        })
        .collect()
}
pub(super) fn deserialize_u16_token_configuration_map<'de, D>(
    deserializer: D,
) -> Result<BTreeMap<TokenContractPosition, TokenConfiguration>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let map: BTreeMap<String, TokenConfiguration> = BTreeMap::deserialize(deserializer)?;
    map.into_iter()
        .map(|(k, v)| {
            k.parse::<TokenContractPosition>()
                .map_err(serde::de::Error::custom)
                .map(|key| (key, v))
        })
        .collect()
}

impl FromPlatformVersioned<DataContract> for DataContractInSerializationFormatV1 {
    fn from_platform_versioned(value: DataContract, platform_version: &PlatformVersion) -> Self {
        match value {
            DataContract::V0(v0) => {
                let DataContractV0 {
                    id,
                    config,
                    version,
                    owner_id,
                    schema_defs,
                    document_types,
                    ..
                } = v0;

                let config = config.config_valid_for_platform_version(platform_version);

                DataContractInSerializationFormatV1 {
                    id,
                    config,
                    version,
                    owner_id,
                    schema_defs,
                    document_schemas: document_types
                        .into_iter()
                        .map(|(key, document_type)| (key, document_type.schema_owned()))
                        .collect(),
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
                }
            }
            DataContract::V1(v1) => {
                let DataContractV1 {
                    id,
                    config,
                    version,
                    owner_id,
                    schema_defs,
                    document_types,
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
                } = v1;

                let config = config.config_valid_for_platform_version(platform_version);

                DataContractInSerializationFormatV1 {
                    id,
                    config,
                    version,
                    owner_id,
                    schema_defs: schema_defs.map(HeldSchemaDefs::into_schema_defs),
                    document_schemas: document_types
                        .into_iter()
                        .map(|(key, document_type)| (key, document_type.schema_owned()))
                        .collect(),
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
                }
            }
        }
    }
}

impl From<DataContract> for DataContractInSerializationFormatV1 {
    fn from(value: DataContract) -> Self {
        match value {
            DataContract::V0(v0) => {
                let DataContractV0 {
                    id,
                    config,
                    version,
                    owner_id,
                    schema_defs,
                    document_types,
                    ..
                } = v0;

                DataContractInSerializationFormatV1 {
                    id,
                    config,
                    version,
                    owner_id,
                    schema_defs,
                    document_schemas: document_types
                        .into_iter()
                        .map(|(key, document_type)| (key, document_type.schema_owned()))
                        .collect(),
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
                }
            }
            DataContract::V1(v1) => {
                let DataContractV1 {
                    id,
                    config,
                    version,
                    owner_id,
                    schema_defs,
                    document_types,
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
                } = v1;

                DataContractInSerializationFormatV1 {
                    id,
                    config,
                    version,
                    owner_id,
                    schema_defs: schema_defs.map(HeldSchemaDefs::into_schema_defs),
                    document_schemas: document_types
                        .into_iter()
                        .map(|(key, document_type)| (key, document_type.schema_owned()))
                        .collect(),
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
                }
            }
        }
    }
}
