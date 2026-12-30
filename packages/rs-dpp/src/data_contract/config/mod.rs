pub mod fee_shares;
mod fields;
mod methods;
pub mod moderation;
pub mod role;
pub mod v0;
pub mod v1;
pub mod v2;
pub mod v3;

use crate::data_contract::config::fee_shares::ContractFeeShares;
use crate::data_contract::config::moderation::ContractModerationConfig;
use crate::data_contract::config::role::ContractRole;
use crate::data_contract::config::v1::{
    DataContractConfigGettersV1, DataContractConfigSettersV1, DataContractConfigV1,
};
use crate::data_contract::config::v2::{DataContractConfigGettersV2, DataContractConfigV2};
use crate::data_contract::config::v3::{DataContractConfigGettersV3, DataContractConfigV3};
use crate::data_contract::storage_requirements::keys_for_document_type::StorageKeyRequirements;
#[cfg(feature = "json-conversion")]
use crate::serialization::JsonConvertible;
#[cfg(feature = "value-conversion")]
use crate::serialization::ValueConvertible;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use derive_more::From;
pub use fields::*;
use platform_value::Value;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use v0::{DataContractConfigGettersV0, DataContractConfigSettersV0, DataContractConfigV0};

/// A contract's config, by format version. Every serde read of one goes through
/// [`DataContractConfigWire`], which refuses a non-null `roles` or `feeShares` key below format
/// 3, as the contract's value readers do, rather than reading the config without them.
/// Consensus never reaches this guard: transitions, stored contracts and proofs decode configs
/// through bincode, whose format 0 to 2 structs have neither field.
#[cfg_attr(feature = "json-conversion", derive(JsonConvertible))]
#[cfg_attr(feature = "value-conversion", derive(ValueConvertible))]
#[derive(
    Serialize, Deserialize, Encode, Decode, Debug, Clone, PartialEq, Eq, From, DecodeUntrusted,
)]
#[serde(tag = "$formatVersion", try_from = "DataContractConfigWire")]
pub enum DataContractConfig {
    #[serde(rename = "0")]
    V0(DataContractConfigV0),
    #[serde(rename = "1")]
    V1(DataContractConfigV1),
    /// Protocol version 14: V1 plus the optional contract moderation declaration.
    #[serde(rename = "2")]
    V2(DataContractConfigV2),
    /// V2 plus the contract's shared roles, which document permissions name.
    #[serde(rename = "3")]
    V3(DataContractConfigV3),
}

/// A config as serde reads it: below format 3 the config and whether its form named a non-null
/// `roles` or `feeShares` key, which a config of that format has no place for.
#[derive(Deserialize)]
#[serde(tag = "$formatVersion")]
enum DataContractConfigWire {
    #[serde(rename = "0")]
    V0(BelowVersion3<DataContractConfigV0>),
    #[serde(rename = "1")]
    V1(BelowVersion3<DataContractConfigV1>),
    #[serde(rename = "2")]
    V2(BelowVersion3<DataContractConfigV2>),
    #[serde(rename = "3")]
    V3(DataContractConfigV3),
}

/// A config of a format below 3, read with the `roles` and `feeShares` keys its format does not
/// have, which the config's own reader would pass over.
#[derive(Deserialize)]
struct BelowVersion3<T> {
    #[serde(flatten)]
    config: T,
    #[serde(default, rename = "roles")]
    roles: Option<serde::de::IgnoredAny>,
    #[serde(default, rename = "feeShares")]
    fee_shares: Option<serde::de::IgnoredAny>,
}

impl TryFrom<DataContractConfigWire> for DataContractConfig {
    type Error = String;

    fn try_from(wire: DataContractConfigWire) -> Result<Self, Self::Error> {
        let (format_version, roles, fee_shares, config) = match wire {
            DataContractConfigWire::V0(read) => {
                (0, read.roles, read.fee_shares, read.config.into())
            }
            DataContractConfigWire::V1(read) => {
                (1, read.roles, read.fee_shares, read.config.into())
            }
            DataContractConfigWire::V2(read) => {
                (2, read.roles, read.fee_shares, read.config.into())
            }
            DataContractConfigWire::V3(config) => return Ok(config.into()),
        };
        if roles.is_some() {
            return Err(v3::roles_not_supported(format_version));
        }
        if fee_shares.is_some() {
            return Err(v3::fee_shares_not_supported(format_version));
        }
        Ok(config)
    }
}

impl DataContractConfig {
    pub fn version(&self) -> u16 {
        match self {
            DataContractConfig::V0(_) => 0,
            DataContractConfig::V1(_) => 1,
            DataContractConfig::V2(_) => 2,
            DataContractConfig::V3(_) => 3,
        }
    }

    pub fn default_for_version(
        platform_version: &PlatformVersion,
    ) -> Result<DataContractConfig, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .config
            .default_current_version
        {
            0 => Ok(DataContractConfigV0::default().into()),
            1 => Ok(DataContractConfigV1::default().into()),
            2 => Ok(DataContractConfigV2::default().into()),
            3 => Ok(DataContractConfigV3::default().into()),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DataContractConfig::default_for_version".to_string(),
                known_versions: vec![0, 1, 2, 3],
                received: version,
            }),
        }
    }

    /// The same config declaring `moderation`, raised to V2 when it is lower. A V0 config keeps
    /// V0's defaults for the V1 fields, and a V3 config stays V3, its roles kept.
    pub fn with_moderation(self, moderation: Option<ContractModerationConfig>) -> Self {
        let mut v2: DataContractConfigV2 = match self {
            DataContractConfig::V3(mut v3) => {
                v3.moderation = moderation;
                return DataContractConfig::V3(v3);
            }
            DataContractConfig::V0(v0) => v1_keeping_integers_unsized(v0).into(),
            DataContractConfig::V1(v1) => v1.into(),
            DataContractConfig::V2(v2) => v2,
        };
        v2.moderation = moderation;
        DataContractConfig::V2(v2)
    }

    /// The same config declaring `fee_shares`, raised to V3 when it is lower and declares
    /// some, since only V3 holds them. A V0 config keeps V0's defaults for the V1 fields, and a
    /// config below V3 given no fee shares stays as it is.
    pub fn with_fee_shares(self, fee_shares: Option<ContractFeeShares>) -> Self {
        let v2: DataContractConfigV2 = match self {
            DataContractConfig::V3(mut v3) => {
                v3.fee_shares = fee_shares;
                return DataContractConfig::V3(v3);
            }
            lower if fee_shares.is_none() => return lower,
            DataContractConfig::V0(v0) => v1_keeping_integers_unsized(v0).into(),
            DataContractConfig::V1(v1) => v1.into(),
            DataContractConfig::V2(v2) => v2,
        };
        let mut v3: DataContractConfigV3 = v2.into();
        v3.fee_shares = fee_shares;
        DataContractConfig::V3(v3)
    }

    /// Refuses a config that declares moderation where the platform version cannot carry the
    /// declaration (before protocol version 14). Lowering it would quietly store an unmoderated
    /// contract, and moderation can never be turned on by an update.
    pub fn ensure_admitted_by_platform_version(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        if self.moderation().is_some()
            && platform_version.dpp.contract_versions.config.max_version < 2
        {
            return Err(ProtocolError::NotSupported(format!(
                "contract moderation is not supported at protocol version {}",
                platform_version.protocol_version
            )));
        }
        // Lowering a config declaring roles would quietly drop them, and roles can never be
        // added by an update
        if self.roles().is_some_and(|roles| !roles.is_empty())
            && platform_version.dpp.contract_versions.config.max_version < 3
        {
            return Err(ProtocolError::NotSupported(format!(
                "contract roles are not supported at protocol version {}",
                platform_version.protocol_version
            )));
        }
        // The same for fee shares, which only a config of version 3 holds
        Self::refuse_fee_shares_the_version_can_not_parse(
            self.fee_shares().is_some(),
            platform_version,
        )
    }

    /// Whether `platform_version` cannot carry the config's `sizedIntegerTypes`
    /// ([`Self::sized_integer_types_lost_at`]).
    pub fn loses_sized_integer_types_at(&self, platform_version: &PlatformVersion) -> bool {
        Self::sized_integer_types_lost_at(self.sized_integer_types(), platform_version)
    }

    /// Whether `platform_version` cannot carry `sizedIntegerTypes` set to
    /// `sized_integer_types`: its config version 0 (`config.max_version` 0, protocol versions
    /// 1 to 8) has no such field, so a config that sizes integer properties, lowered to it
    /// ([`Self::config_valid_for_platform_version`]) or read at it ([`Self::from_value`]),
    /// reads every integer property as a 64-bit integer instead.
    pub fn sized_integer_types_lost_at(
        sized_integer_types: bool,
        platform_version: &PlatformVersion,
    ) -> bool {
        platform_version.dpp.contract_versions.config.max_version == 0 && sized_integer_types
    }

    /// Adjusts the current `DataContractConfig` to be valid for the provided platform version.
    ///
    /// The config version follows the platform version, never the config's content: a config
    /// is lowered only where the platform version does not admit it (V1 to V0 below protocol
    /// version 9, V2 to V1 below protocol version 14). From protocol version 14 every new
    /// contract carries a V2 config, moderated or not. Lowering a V2 would drop a moderation
    /// declaration, so a contract is only serialized once
    /// [`ensure_admitted_by_platform_version`](Self::ensure_admitted_by_platform_version) has
    /// refused that case. Consensus never sees it either way: a contract create or update
    /// carrying a V2 config is inactive before protocol version 14
    /// (`StateTransition::active_version_range`).
    pub fn config_valid_for_platform_version(
        self,
        platform_version: &PlatformVersion,
    ) -> DataContractConfig {
        let max_version = platform_version.dpp.contract_versions.config.max_version;
        match self {
            DataContractConfig::V0(v0) => DataContractConfig::V0(v0),
            DataContractConfig::V1(v1) => {
                if max_version == 0 {
                    DataContractConfig::V0(v1.into())
                } else {
                    DataContractConfig::V1(v1)
                }
            }
            DataContractConfig::V2(v2) => {
                if max_version < 2 {
                    DataContractConfig::V1(v2.into())
                        .config_valid_for_platform_version(platform_version)
                } else {
                    DataContractConfig::V2(v2)
                }
            }
            // Lowering a V3 drops its roles, so a contract declaring some is refused first
            // (`ensure_admitted_by_platform_version`)
            DataContractConfig::V3(v3) => {
                if max_version < 3 {
                    DataContractConfig::V2(v3.into())
                        .config_valid_for_platform_version(platform_version)
                } else {
                    DataContractConfig::V3(v3)
                }
            }
        }
    }

    /// This config with `patch` laid over it: a map, in the config's value form, of the fields
    /// to change. Each field `patch` gives replaces the config's, and every other keeps its
    /// value. For a client's edit of a contract's config
    /// (`DataContract::patch_config_and_rebuild_document_types`).
    ///
    /// * `sizedIntegerTypes` left out, or given as null, keeps the config's own, off for a
    ///   generation 0 config, which has no such field. Read with the default of a later
    ///   generation, on, a patch that never named it would size every integer property.
    /// * The result is in this config's generation, or in the earliest later one that holds
    ///   what the result declares: generation 1 for `sizedIntegerTypes: true`, 2 for a
    ///   moderation declaration, 3 for roles or fee shares. A `$formatVersion` in `patch` is
    ///   passed over: the generation follows what the config declares.
    /// * A null clears a field that may be absent (the moderation declaration, a bounded key
    ///   requirement, the roles, the fee shares), and so does an empty map of roles, which
    ///   declares none: it does not take the config to generation 3, and in a generation 3
    ///   config either leaves an empty map of roles.
    /// * A value of the wrong type for its field is refused, `sizedIntegerTypes` included
    ///   whatever the generation.
    ///
    /// Whether a protocol version can hold the result is not judged here
    /// ([`Self::ensure_admitted_by_platform_version`], [`Self::loses_sized_integer_types_at`]).
    pub fn patched_with(&self, patch: Value) -> Result<DataContractConfig, ProtocolError> {
        const FORMAT_VERSION: &str = "$formatVersion";
        const SIZED_INTEGER_TYPES: &str = "sizedIntegerTypes";

        let mut config = platform_value::to_value(self)?;
        for (field, value) in patch.into_map()? {
            let field = field.to_str()?;
            let passed_over =
                field == FORMAT_VERSION || (field == SIZED_INTEGER_TYPES && value.is_null());
            if !passed_over {
                config.set_value(field, value)?;
            }
        }
        // A generation 0 config has no such key, and a later one reads its absence as on
        let sized_integer_types = match config.get_optional_bool(SIZED_INTEGER_TYPES)? {
            Some(sized_integer_types) => sized_integer_types,
            None => self.sized_integer_types(),
        };
        config.set_value(SIZED_INTEGER_TYPES, Value::Bool(sized_integer_types))?;

        let declares_roles = config
            .get_optional_value(property::ROLES)?
            .is_some_and(|roles| match roles {
                Value::Null => false,
                Value::Map(roles) => !roles.is_empty(),
                _ => true,
            });
        let declares_fee_shares = config
            .get_optional_value(property::FEE_SHARES)?
            .is_some_and(|fee_shares| !fee_shares.is_null());
        let declares_moderation = config
            .get_optional_value(property::MODERATION)?
            .is_some_and(|moderation| !moderation.is_null());
        let needed = if declares_roles || declares_fee_shares {
            3
        } else if declares_moderation {
            2
        } else if sized_integer_types {
            1
        } else {
            0
        };
        let generation = self.version().max(needed);
        if !declares_roles {
            // No roles are declared, by a null or by an empty map. A generation below 3 has
            // no such key and its reader refuses one that is not null; the reader of
            // generation 3 takes a map
            let no_roles = if generation < 3 {
                Value::Null
            } else {
                Value::Map(Vec::new())
            };
            config.set_value(property::ROLES, no_roles)?;
        }
        config.set_value(FORMAT_VERSION, Value::Text(generation.to_string()))?;
        platform_value::from_value(config).map_err(ProtocolError::ValueError)
    }

    /// The config in the lowest generation `platform_version` registers
    /// (`config.min_version`), every value kept: a generation 0 config, which has no
    /// `sizedIntegerTypes`, becomes generation 1 with it off, so integer properties stay
    /// 64-bit integers. Any other config is at or above every minimum and is returned as it
    /// is.
    ///
    /// The generation is more than a container: from generation 1 a transferable or tradeable
    /// document type has `$creatorId`, and documents are no longer written in their first
    /// format. So this is a client's explicit step ([`DataContract::rebuild_at`]), which
    /// rebuilds the document types with it, and never something a conversion does on the way
    /// out.
    ///
    /// [`DataContract::rebuild_at`]: crate::data_contract::DataContract::rebuild_at
    pub(in crate::data_contract) fn raised_to_minimum_at(
        self,
        platform_version: &PlatformVersion,
    ) -> DataContractConfig {
        match self {
            DataContractConfig::V0(v0)
                if platform_version.dpp.contract_versions.config.min_version >= 1 =>
            {
                DataContractConfig::V1(v1_keeping_integers_unsized(v0))
            }
            config => config,
        }
    }

    /// The config's values in the newest generation, for comparing what two configs of
    /// different generations declare: a generation that lacks a field holds what the field is
    /// when absent (`sizedIntegerTypes` off, no moderation, no roles, no fee shares).
    pub(in crate::data_contract) fn values_in_newest_generation(self) -> DataContractConfigV3 {
        let v1 = match self {
            DataContractConfig::V0(v0) => v1_keeping_integers_unsized(v0),
            DataContractConfig::V1(v1) => v1,
            DataContractConfig::V2(v2) => return v2.into(),
            DataContractConfig::V3(v3) => return v3,
        };
        DataContractConfigV2::from(v1).into()
    }

    /// A config version below 3 has no `roles` key and would parse a value around one,
    /// dropping it. Where the platform version admits no config of version 3, a config
    /// declaring roles is refused instead, like lowering a config declaring roles.
    fn refuse_roles_the_version_can_not_parse(
        declares_roles: bool,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        if declares_roles && platform_version.dpp.contract_versions.config.max_version < 3 {
            return Err(ProtocolError::NotSupported(format!(
                "contract roles are not supported at protocol version {}",
                platform_version.protocol_version
            )));
        }
        Ok(())
    }

    /// The same for fee shares: a config version below 3 has no `feeShares` key and would
    /// parse a value around one, dropping it. Where the platform version admits no config of
    /// version 3, a config declaring fee shares is refused instead. Whether the platform
    /// version selects fee shares is another question, answered where a transition carrying
    /// the contract is decoded ([`ContractFeeShares::is_active_at`]).
    fn refuse_fee_shares_the_version_can_not_parse(
        declares_fee_shares: bool,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        if declares_fee_shares && platform_version.dpp.contract_versions.config.max_version < 3 {
            return Err(ProtocolError::NotSupported(format!(
                "contract fee shares are not supported at protocol version {}",
                platform_version.protocol_version
            )));
        }
        Ok(())
    }

    /// The config version a config without a format version is read as at `platform_version`:
    /// the platform version's default, or 3, the version carrying shared roles, for one
    /// declaring them (`declares_roles`: its `roles` is present and not null). A platform
    /// version admitting no config of version 3 refuses one declaring roles. A client tagging
    /// a config it assembles asks this rather than keeping a rule of its own.
    pub fn version_to_read(
        declares_roles: bool,
        platform_version: &PlatformVersion,
    ) -> Result<u16, ProtocolError> {
        Self::version_to_read_declaring(declares_roles, false, platform_version)
    }

    /// [`Self::version_to_read`] for a config that may also declare fee shares
    /// (`declares_fee_shares`: its `feeShares` is present and not null), which only version 3
    /// carries either. The readers of this module ask it, and so does a client that tags a
    /// config it assembles: a lower tag would parse the config around its declaration.
    pub fn version_to_read_declaring(
        declares_roles: bool,
        declares_fee_shares: bool,
        platform_version: &PlatformVersion,
    ) -> Result<u16, ProtocolError> {
        Self::refuse_roles_the_version_can_not_parse(declares_roles, platform_version)?;
        Self::refuse_fee_shares_the_version_can_not_parse(declares_fee_shares, platform_version)?;
        let default = platform_version
            .dpp
            .contract_versions
            .config
            .default_current_version;
        Ok(if declares_roles || declares_fee_shares {
            default.max(3)
        } else {
            default
        })
    }

    /// A config version below 2 has no `moderation` key and would parse a value around one,
    /// dropping it. Refused instead, like lowering a moderated config.
    fn refuse_moderation_the_version_can_not_parse(
        declares_moderation: bool,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        if declares_moderation
            && platform_version
                .dpp
                .contract_versions
                .config
                .default_current_version
                < 2
        {
            return Err(ProtocolError::NotSupported(format!(
                "contract moderation is not supported at protocol version {}",
                platform_version.protocol_version
            )));
        }
        Ok(())
    }

    /// **KEEP-AS-EXCEPTION** in the JSON/Value canonical-trait migration —
    /// this is a context-aware constructor, not a parallel conversion path:
    /// it dispatches the config variant on `platform_version` (the input map
    /// carries no `$formatVersion` tag in the contract-creation flow), so
    /// canonical `ValueConvertible::from_object` cannot replace it.
    ///
    /// A config is read as the platform version's default config version, except one declaring
    /// shared roles or fee shares, which is read as version 3, the version carrying them, where
    /// the platform version admits it: from protocol version 16 the default stays 2, and a
    /// contract carries a version 3 config only where it declares one of them.
    pub fn from_value(
        value: Value,
        platform_version: &PlatformVersion,
    ) -> Result<DataContractConfig, ProtocolError> {
        let mut read_as = platform_version
            .dpp
            .contract_versions
            .config
            .default_current_version;
        if let Value::Map(map) = &value {
            let declares_moderation = map.iter().any(|(key, value)| {
                key.as_text() == Some(property::MODERATION) && !value.is_null()
            });
            Self::refuse_moderation_the_version_can_not_parse(
                declares_moderation,
                platform_version,
            )?;
            let declares_roles = map
                .iter()
                .any(|(key, value)| key.as_text() == Some(property::ROLES) && !value.is_null());
            let declares_fee_shares = map.iter().any(|(key, value)| {
                key.as_text() == Some(property::FEE_SHARES) && !value.is_null()
            });
            read_as = Self::version_to_read_declaring(
                declares_roles,
                declares_fee_shares,
                platform_version,
            )?;
            v3::refuse_unread_roles(&value, read_as)?;
        }
        match read_as {
            0 => {
                let config: DataContractConfigV0 = platform_value::from_value(value)?;
                Ok(config.into())
            }
            1 => {
                let config: DataContractConfigV1 = platform_value::from_value(value)?;
                Ok(config.into())
            }
            2 => {
                let config: DataContractConfigV2 = platform_value::from_value(value)?;
                Ok(config.into())
            }
            3 => {
                let config: DataContractConfigV3 = platform_value::from_value(value)?;
                Ok(config.into())
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DataContractConfig::from_value".to_string(),
                known_versions: vec![0, 1, 2, 3],
                received: version,
            }),
        }
    }

    // TODO: Remove, it's not using
    /// Retrieve contract configuration properties.
    ///
    /// This method takes a BTreeMap representing a contract and retrieves
    /// the configuration properties based on the values found in the map.
    ///
    /// The process of retrieving contract configuration properties is versioned,
    /// and the version is determined by the platform version parameter.
    /// If the version is not supported, an error is returned.
    ///
    /// # Parameters
    ///
    /// * `contract`: BTreeMap representing the contract.
    /// * `platform_version`: The platform version being used.
    ///
    /// # Returns
    ///
    /// * `Result<ContractConfig, ProtocolError>`: On success, a ContractConfig.
    ///   On failure, a ProtocolError.
    pub(in crate::data_contract) fn get_contract_configuration_properties(
        contract: &BTreeMap<String, Value>,
        platform_version: &PlatformVersion,
    ) -> Result<DataContractConfig, ProtocolError> {
        Self::refuse_moderation_the_version_can_not_parse(
            contract
                .get(property::MODERATION)
                .is_some_and(|value| !value.is_null()),
            platform_version,
        )?;
        let read_as = Self::version_to_read_declaring(
            contract
                .get(property::ROLES)
                .is_some_and(|value| !value.is_null()),
            contract
                .get(property::FEE_SHARES)
                .is_some_and(|value| !value.is_null()),
            platform_version,
        )?;
        match read_as {
            0 => Ok(
                DataContractConfigV0::get_contract_configuration_properties_v0(contract)?.into(),
            ),
            1 => Ok(
                DataContractConfigV1::get_contract_configuration_properties_v1(contract)?.into(),
            ),
            2 => Ok(
                DataContractConfigV2::get_contract_configuration_properties_v2(contract)?.into(),
            ),
            3 => Ok(
                DataContractConfigV3::get_contract_configuration_properties_v3(contract)?.into(),
            ),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DataContractConfig::get_contract_configuration_properties".to_string(),
                known_versions: vec![0, 1, 2, 3],
                received: version,
            }),
        }
    }
}

/// A generation 0 config in generation 1, every value kept and `sizedIntegerTypes` off:
/// generation 0 has no such field, and its integer properties are 64-bit integers.
fn v1_keeping_integers_unsized(v0: DataContractConfigV0) -> DataContractConfigV1 {
    DataContractConfigV1 {
        can_be_deleted: v0.can_be_deleted,
        readonly: v0.readonly,
        keeps_history: v0.keeps_history,
        documents_keep_history_contract_default: v0.documents_keep_history_contract_default,
        documents_mutable_contract_default: v0.documents_mutable_contract_default,
        documents_can_be_deleted_contract_default: v0.documents_can_be_deleted_contract_default,
        requires_identity_encryption_bounded_key: v0.requires_identity_encryption_bounded_key,
        requires_identity_decryption_bounded_key: v0.requires_identity_decryption_bounded_key,
        sized_integer_types: false,
    }
}

impl DataContractConfigGettersV0 for DataContractConfig {
    fn can_be_deleted(&self) -> bool {
        match self {
            DataContractConfig::V0(v0) => v0.can_be_deleted,
            DataContractConfig::V1(v1) => v1.can_be_deleted,
            DataContractConfig::V2(v2) => v2.can_be_deleted,
            DataContractConfig::V3(v3) => v3.can_be_deleted,
        }
    }

    fn readonly(&self) -> bool {
        match self {
            DataContractConfig::V0(v0) => v0.readonly,
            DataContractConfig::V1(v1) => v1.readonly,
            DataContractConfig::V2(v2) => v2.readonly,
            DataContractConfig::V3(v3) => v3.readonly,
        }
    }

    fn keeps_history(&self) -> bool {
        match self {
            DataContractConfig::V0(v0) => v0.keeps_history,
            DataContractConfig::V1(v1) => v1.keeps_history,
            DataContractConfig::V2(v2) => v2.keeps_history,
            DataContractConfig::V3(v3) => v3.keeps_history,
        }
    }

    fn documents_keep_history_contract_default(&self) -> bool {
        match self {
            DataContractConfig::V0(v0) => v0.documents_keep_history_contract_default,
            DataContractConfig::V1(v1) => v1.documents_keep_history_contract_default,
            DataContractConfig::V2(v2) => v2.documents_keep_history_contract_default,
            DataContractConfig::V3(v3) => v3.documents_keep_history_contract_default,
        }
    }

    fn documents_mutable_contract_default(&self) -> bool {
        match self {
            DataContractConfig::V0(v0) => v0.documents_mutable_contract_default,
            DataContractConfig::V1(v1) => v1.documents_mutable_contract_default,
            DataContractConfig::V2(v2) => v2.documents_mutable_contract_default,
            DataContractConfig::V3(v3) => v3.documents_mutable_contract_default,
        }
    }

    fn documents_can_be_deleted_contract_default(&self) -> bool {
        match self {
            DataContractConfig::V0(v0) => v0.documents_can_be_deleted_contract_default,
            DataContractConfig::V1(v1) => v1.documents_can_be_deleted_contract_default,
            DataContractConfig::V2(v2) => v2.documents_can_be_deleted_contract_default,
            DataContractConfig::V3(v3) => v3.documents_can_be_deleted_contract_default,
        }
    }

    /// Encryption key storage requirements
    fn requires_identity_encryption_bounded_key(&self) -> Option<StorageKeyRequirements> {
        match self {
            DataContractConfig::V0(v0) => v0.requires_identity_encryption_bounded_key,
            DataContractConfig::V1(v1) => v1.requires_identity_encryption_bounded_key,
            DataContractConfig::V2(v2) => v2.requires_identity_encryption_bounded_key,
            DataContractConfig::V3(v3) => v3.requires_identity_encryption_bounded_key,
        }
    }

    /// Decryption key storage requirements
    fn requires_identity_decryption_bounded_key(&self) -> Option<StorageKeyRequirements> {
        match self {
            DataContractConfig::V0(v0) => v0.requires_identity_decryption_bounded_key,
            DataContractConfig::V1(v1) => v1.requires_identity_decryption_bounded_key,
            DataContractConfig::V2(v2) => v2.requires_identity_decryption_bounded_key,
            DataContractConfig::V3(v3) => v3.requires_identity_decryption_bounded_key,
        }
    }
}

impl DataContractConfigSettersV0 for DataContractConfig {
    fn set_can_be_deleted(&mut self, value: bool) {
        match self {
            DataContractConfig::V0(v0) => v0.can_be_deleted = value,
            DataContractConfig::V1(v1) => v1.can_be_deleted = value,
            DataContractConfig::V2(v2) => v2.can_be_deleted = value,
            DataContractConfig::V3(v3) => v3.can_be_deleted = value,
        }
    }

    fn set_readonly(&mut self, value: bool) {
        match self {
            DataContractConfig::V0(v0) => v0.readonly = value,
            DataContractConfig::V1(v1) => v1.readonly = value,
            DataContractConfig::V2(v2) => v2.readonly = value,
            DataContractConfig::V3(v3) => v3.readonly = value,
        }
    }

    fn set_keeps_history(&mut self, value: bool) {
        match self {
            DataContractConfig::V0(v0) => v0.keeps_history = value,
            DataContractConfig::V1(v1) => v1.keeps_history = value,
            DataContractConfig::V2(v2) => v2.keeps_history = value,
            DataContractConfig::V3(v3) => v3.keeps_history = value,
        }
    }

    fn set_documents_keep_history_contract_default(&mut self, value: bool) {
        match self {
            DataContractConfig::V0(v0) => v0.documents_keep_history_contract_default = value,
            DataContractConfig::V1(v1) => v1.documents_keep_history_contract_default = value,
            DataContractConfig::V2(v2) => v2.documents_keep_history_contract_default = value,
            DataContractConfig::V3(v3) => v3.documents_keep_history_contract_default = value,
        }
    }

    fn set_documents_can_be_deleted_contract_default(&mut self, value: bool) {
        match self {
            DataContractConfig::V0(v0) => v0.documents_can_be_deleted_contract_default = value,
            DataContractConfig::V1(v1) => v1.documents_can_be_deleted_contract_default = value,
            DataContractConfig::V2(v2) => v2.documents_can_be_deleted_contract_default = value,
            DataContractConfig::V3(v3) => v3.documents_can_be_deleted_contract_default = value,
        }
    }

    fn set_documents_mutable_contract_default(&mut self, value: bool) {
        match self {
            DataContractConfig::V0(v0) => v0.documents_mutable_contract_default = value,
            DataContractConfig::V1(v1) => v1.documents_mutable_contract_default = value,
            DataContractConfig::V2(v2) => v2.documents_mutable_contract_default = value,
            DataContractConfig::V3(v3) => v3.documents_mutable_contract_default = value,
        }
    }

    fn set_requires_identity_encryption_bounded_key(
        &mut self,
        value: Option<StorageKeyRequirements>,
    ) {
        match self {
            DataContractConfig::V0(v0) => v0.requires_identity_encryption_bounded_key = value,
            DataContractConfig::V1(v1) => v1.requires_identity_encryption_bounded_key = value,
            DataContractConfig::V2(v2) => v2.requires_identity_encryption_bounded_key = value,
            DataContractConfig::V3(v3) => v3.requires_identity_encryption_bounded_key = value,
        }
    }

    fn set_requires_identity_decryption_bounded_key(
        &mut self,
        value: Option<StorageKeyRequirements>,
    ) {
        match self {
            DataContractConfig::V0(v0) => v0.requires_identity_decryption_bounded_key = value,
            DataContractConfig::V1(v1) => v1.requires_identity_decryption_bounded_key = value,
            DataContractConfig::V2(v2) => v2.requires_identity_decryption_bounded_key = value,
            DataContractConfig::V3(v3) => v3.requires_identity_decryption_bounded_key = value,
        }
    }
}

impl DataContractConfigGettersV1 for DataContractConfig {
    fn sized_integer_types(&self) -> bool {
        match self {
            DataContractConfig::V0(_) => false,
            DataContractConfig::V1(v1) => v1.sized_integer_types,
            DataContractConfig::V2(v2) => v2.sized_integer_types,
            DataContractConfig::V3(v3) => v3.sized_integer_types,
        }
    }
}

impl DataContractConfigSettersV1 for DataContractConfig {
    fn set_sized_integer_types_enabled(&mut self, enable: bool) {
        match self {
            DataContractConfig::V0(_) => {}
            DataContractConfig::V1(v1) => v1.sized_integer_types = enable,
            DataContractConfig::V2(v2) => v2.sized_integer_types = enable,
            DataContractConfig::V3(v3) => v3.sized_integer_types = enable,
        }
    }
}

impl DataContractConfigGettersV2 for DataContractConfig {
    fn moderation(&self) -> Option<&ContractModerationConfig> {
        match self {
            DataContractConfig::V0(_) | DataContractConfig::V1(_) => None,
            DataContractConfig::V2(v2) => v2.moderation.as_ref(),
            DataContractConfig::V3(v3) => v3.moderation.as_ref(),
        }
    }
}

impl DataContractConfigGettersV3 for DataContractConfig {
    fn roles(&self) -> Option<&BTreeMap<String, ContractRole>> {
        match self {
            DataContractConfig::V0(_) | DataContractConfig::V1(_) | DataContractConfig::V2(_) => {
                None
            }
            DataContractConfig::V3(v3) => Some(&v3.roles),
        }
    }

    fn fee_shares(&self) -> Option<&ContractFeeShares> {
        match self {
            DataContractConfig::V0(_) | DataContractConfig::V1(_) | DataContractConfig::V2(_) => {
                None
            }
            DataContractConfig::V3(v3) => v3.fee_shares.as_ref(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_contract::config::v0::DataContractConfigV0;
    use crate::data_contract::config::v1::DataContractConfigV1;
    use crate::data_contract::storage_requirements::keys_for_document_type::StorageKeyRequirements;
    use platform_version::version::PlatformVersion;

    mod default_for_version {
        use super::*;

        #[test]
        fn default_for_latest_platform_version() {
            let platform_version = PlatformVersion::latest();
            let config = DataContractConfig::default_for_version(platform_version)
                .expect("should create config for latest version");

            // Latest platform version uses contract config V1
            let expected_version = platform_version
                .dpp
                .contract_versions
                .config
                .default_current_version;

            assert_eq!(config.version(), expected_version);
        }

        #[test]
        fn default_for_first_platform_version() {
            let platform_version = PlatformVersion::first();
            let config = DataContractConfig::default_for_version(platform_version)
                .expect("should create config for first version");

            let expected_version = platform_version
                .dpp
                .contract_versions
                .config
                .default_current_version;

            assert_eq!(config.version(), expected_version);
        }
    }

    mod version_method {
        use super::*;

        #[test]
        fn v0_reports_version_0() {
            let config = DataContractConfig::V0(DataContractConfigV0::default());
            assert_eq!(config.version(), 0);
        }

        #[test]
        fn v1_reports_version_1() {
            let config = DataContractConfig::V1(DataContractConfigV1::default());
            assert_eq!(config.version(), 1);
        }
    }

    mod from_conversions {
        use super::*;

        #[test]
        fn v0_into_config() {
            let v0 = DataContractConfigV0::default();
            let config: DataContractConfig = v0.into();
            assert_eq!(config.version(), 0);
        }

        #[test]
        fn v1_into_config() {
            let v1 = DataContractConfigV1::default();
            let config: DataContractConfig = v1.into();
            assert_eq!(config.version(), 1);
        }

        #[test]
        fn v1_to_v0_conversion_preserves_fields() {
            let v1 = DataContractConfigV1 {
                can_be_deleted: true,
                readonly: true,
                keeps_history: true,
                documents_keep_history_contract_default: true,
                documents_mutable_contract_default: false,
                documents_can_be_deleted_contract_default: false,
                requires_identity_encryption_bounded_key: None,
                requires_identity_decryption_bounded_key: None,
                sized_integer_types: true,
            };
            let v0: DataContractConfigV0 = v1.into();
            assert!(v0.can_be_deleted);
            assert!(v0.readonly);
            assert!(v0.keeps_history);
            assert!(v0.documents_keep_history_contract_default);
            assert!(!v0.documents_mutable_contract_default);
            assert!(!v0.documents_can_be_deleted_contract_default);
        }
    }

    mod getters_v0 {
        use super::*;

        #[test]
        fn default_v0_getter_values() {
            let config = DataContractConfig::V0(DataContractConfigV0::default());
            assert_eq!(config.can_be_deleted(), DEFAULT_CONTRACT_CAN_BE_DELETED);
            assert_eq!(config.readonly(), !DEFAULT_CONTRACT_MUTABILITY);
            assert_eq!(config.keeps_history(), DEFAULT_CONTRACT_KEEPS_HISTORY);
            assert_eq!(
                config.documents_keep_history_contract_default(),
                DEFAULT_CONTRACT_DOCUMENTS_KEEPS_HISTORY
            );
            assert_eq!(
                config.documents_mutable_contract_default(),
                DEFAULT_CONTRACT_DOCUMENT_MUTABILITY
            );
            assert_eq!(
                config.documents_can_be_deleted_contract_default(),
                DEFAULT_CONTRACT_DOCUMENTS_CAN_BE_DELETED
            );
            assert!(config.requires_identity_encryption_bounded_key().is_none());
            assert!(config.requires_identity_decryption_bounded_key().is_none());
        }

        #[test]
        fn default_v1_getter_values() {
            let config = DataContractConfig::V1(DataContractConfigV1::default());
            assert_eq!(config.can_be_deleted(), DEFAULT_CONTRACT_CAN_BE_DELETED);
            assert_eq!(config.readonly(), !DEFAULT_CONTRACT_MUTABILITY);
            assert_eq!(config.keeps_history(), DEFAULT_CONTRACT_KEEPS_HISTORY);
            assert_eq!(
                config.documents_keep_history_contract_default(),
                DEFAULT_CONTRACT_DOCUMENTS_KEEPS_HISTORY
            );
            assert_eq!(
                config.documents_mutable_contract_default(),
                DEFAULT_CONTRACT_DOCUMENT_MUTABILITY
            );
            assert_eq!(
                config.documents_can_be_deleted_contract_default(),
                DEFAULT_CONTRACT_DOCUMENTS_CAN_BE_DELETED
            );
        }
    }

    mod setters_v0 {
        use super::*;

        #[test]
        fn set_can_be_deleted_on_v0() {
            let mut config = DataContractConfig::V0(DataContractConfigV0::default());
            config.set_can_be_deleted(true);
            assert!(config.can_be_deleted());
            config.set_can_be_deleted(false);
            assert!(!config.can_be_deleted());
        }

        #[test]
        fn set_readonly_on_v1() {
            let mut config = DataContractConfig::V1(DataContractConfigV1::default());
            config.set_readonly(true);
            assert!(config.readonly());
            config.set_readonly(false);
            assert!(!config.readonly());
        }

        #[test]
        fn set_keeps_history() {
            let mut config = DataContractConfig::V0(DataContractConfigV0::default());
            config.set_keeps_history(true);
            assert!(config.keeps_history());
        }

        #[test]
        fn set_documents_keep_history() {
            let mut config = DataContractConfig::V1(DataContractConfigV1::default());
            config.set_documents_keep_history_contract_default(true);
            assert!(config.documents_keep_history_contract_default());
        }

        #[test]
        fn set_documents_mutable() {
            let mut config = DataContractConfig::V0(DataContractConfigV0::default());
            config.set_documents_mutable_contract_default(false);
            assert!(!config.documents_mutable_contract_default());
        }

        #[test]
        fn set_documents_can_be_deleted() {
            let mut config = DataContractConfig::V1(DataContractConfigV1::default());
            config.set_documents_can_be_deleted_contract_default(false);
            assert!(!config.documents_can_be_deleted_contract_default());
        }

        #[test]
        fn set_encryption_key_requirements() {
            let mut config = DataContractConfig::V0(DataContractConfigV0::default());
            config
                .set_requires_identity_encryption_bounded_key(Some(StorageKeyRequirements::Unique));
            assert_eq!(
                config.requires_identity_encryption_bounded_key(),
                Some(StorageKeyRequirements::Unique)
            );
        }

        #[test]
        fn set_decryption_key_requirements() {
            let mut config = DataContractConfig::V1(DataContractConfigV1::default());
            config
                .set_requires_identity_decryption_bounded_key(Some(StorageKeyRequirements::Unique));
            assert_eq!(
                config.requires_identity_decryption_bounded_key(),
                Some(StorageKeyRequirements::Unique)
            );
        }
    }

    mod getters_setters_v1 {
        use super::*;

        #[test]
        fn sized_integer_types_default_v1() {
            let config = DataContractConfig::V1(DataContractConfigV1::default());
            // V1 defaults to sized_integer_types = true
            assert!(config.sized_integer_types());
        }

        #[test]
        fn sized_integer_types_v0_always_false() {
            let config = DataContractConfig::V0(DataContractConfigV0::default());
            assert!(!config.sized_integer_types());
        }

        #[test]
        fn set_sized_integer_types_on_v1() {
            let mut config = DataContractConfig::V1(DataContractConfigV1::default());
            config.set_sized_integer_types_enabled(false);
            assert!(!config.sized_integer_types());
            config.set_sized_integer_types_enabled(true);
            assert!(config.sized_integer_types());
        }

        #[test]
        fn set_sized_integer_types_on_v0_is_noop() {
            let mut config = DataContractConfig::V0(DataContractConfigV0::default());
            config.set_sized_integer_types_enabled(true);
            // V0 does not support sized_integer_types; should remain false
            assert!(!config.sized_integer_types());
        }
    }

    mod config_valid_for_platform_version {
        use super::*;

        #[test]
        fn v0_stays_v0_regardless_of_platform() {
            let config = DataContractConfig::V0(DataContractConfigV0::default());
            let result = config.config_valid_for_platform_version(PlatformVersion::latest());
            assert_eq!(result.version(), 0);
        }

        #[test]
        fn v1_downgraded_to_v0_when_max_version_is_0() {
            let config = DataContractConfig::V1(DataContractConfigV1 {
                can_be_deleted: true,
                readonly: false,
                keeps_history: true,
                documents_keep_history_contract_default: false,
                documents_mutable_contract_default: true,
                documents_can_be_deleted_contract_default: true,
                requires_identity_encryption_bounded_key: None,
                requires_identity_decryption_bounded_key: None,
                sized_integer_types: true,
            });

            // Use first platform version which has config max_version = 0
            let platform_version = PlatformVersion::first();
            if platform_version.dpp.contract_versions.config.max_version == 0 {
                let result = config.config_valid_for_platform_version(platform_version);
                assert_eq!(result.version(), 0);
                // The converted V0 should preserve basic fields
                assert!(result.can_be_deleted());
            }
        }

        #[test]
        fn v2_follows_the_platform_version_whatever_it_declares() {
            let moderated = DataContractConfig::V2(DataContractConfigV2 {
                moderation: Some(ContractModerationConfig {
                    banlist: true,
                    suspensions: false,
                    moderators: Default::default(),
                    warnings: false,
                }),
                ..DataContractConfigV2::default()
            });
            let unmoderated = DataContractConfig::V2(DataContractConfigV2::default());

            // Protocol versions 14 and 15 admit V2, so both stay V2: the version is the
            // platform version's, not a function of whether moderation is declared.
            let v15 = PlatformVersion::get(15).expect("protocol version 15");
            for config in [moderated.clone(), unmoderated.clone()] {
                assert_eq!(config.config_valid_for_platform_version(v15).version(), 2);
            }
            assert_eq!(
                DataContractConfig::default_for_version(v15)
                    .expect("default config")
                    .version(),
                2
            );

            // Protocol version 13 does not, so both are lowered to V1.
            let v13 = PlatformVersion::get(13).expect("protocol version 13");
            for config in [moderated, unmoderated] {
                assert_eq!(config.config_valid_for_platform_version(v13).version(), 1);
            }
        }

        #[test]
        fn a_moderation_declaration_is_refused_where_the_version_can_not_carry_it() {
            let moderated = DataContractConfig::V2(DataContractConfigV2 {
                moderation: Some(ContractModerationConfig {
                    banlist: true,
                    suspensions: false,
                    moderators: Default::default(),
                    warnings: false,
                }),
                ..DataContractConfigV2::default()
            });
            let unmoderated = DataContractConfig::V2(DataContractConfigV2::default());
            let latest = PlatformVersion::latest();
            let v13 = PlatformVersion::get(13).expect("protocol version 13");

            // Lowering would drop the declaration for good, so it is refused, not dropped.
            assert!(moderated
                .ensure_admitted_by_platform_version(latest)
                .is_ok());
            assert!(matches!(
                moderated.ensure_admitted_by_platform_version(v13),
                Err(ProtocolError::NotSupported(_))
            ));
            assert!(unmoderated.ensure_admitted_by_platform_version(v13).is_ok());

            // The same for a value parsed by a config version that has no such key.
            let value = platform_value::platform_value!({
                "moderation": { "banlist": true },
            });
            assert!(matches!(
                DataContractConfig::from_value(value.clone(), v13),
                Err(ProtocolError::NotSupported(_))
            ));
            assert!(DataContractConfig::from_value(value, latest)
                .expect("from_value")
                .moderation()
                .is_some());
        }

        #[test]
        fn v1_stays_v1_when_max_version_is_1_or_higher() {
            let config = DataContractConfig::V1(DataContractConfigV1::default());
            let platform_version = PlatformVersion::latest();
            if platform_version.dpp.contract_versions.config.max_version >= 1 {
                let result = config.config_valid_for_platform_version(platform_version);
                assert_eq!(result.version(), 1);
            }
        }
    }

    /// V0's `get_contract_configuration_properties_v0` has a historical
    /// copy-paste quirk: the decryption bounded-key field is parsed from
    /// the `requiresIdentityEncryptionBoundedKey` property (not the matching
    /// DECRYPTION one). This is part of V0 protocol behavior and MUST NOT be
    /// changed — altering it would fork the chain. V1 parses correctly; see
    /// `v1/mod.rs`. These tests lock the V0 behavior in place so the quirk
    /// is not silently "fixed" by a future well-intentioned refactor.
    mod get_contract_configuration_properties_v0_consensus_lock {
        use super::*;
        use crate::data_contract::config::property::{
            REQUIRES_IDENTITY_DECRYPTION_BOUNDED_KEY, REQUIRES_IDENTITY_ENCRYPTION_BOUNDED_KEY,
        };
        use platform_value::Value;
        use std::collections::BTreeMap;

        /// When the ENCRYPTION property is set, V0 applies that value to
        /// BOTH the encryption and decryption fields — because the parser
        /// reads both from the same key.
        #[test]
        fn encryption_property_populates_both_fields() {
            let mut map: BTreeMap<String, Value> = BTreeMap::new();
            map.insert(
                REQUIRES_IDENTITY_ENCRYPTION_BOUNDED_KEY.to_string(),
                Value::U8(StorageKeyRequirements::Unique as u8),
            );

            let config = DataContractConfigV0::get_contract_configuration_properties_v0(&map)
                .expect("should parse V0 config");

            assert_eq!(
                config.requires_identity_encryption_bounded_key,
                Some(StorageKeyRequirements::Unique)
            );
            assert_eq!(
                config.requires_identity_decryption_bounded_key,
                Some(StorageKeyRequirements::Unique),
                "V0 consensus quirk: decryption field is read from the ENCRYPTION key"
            );
        }

        /// When ONLY the DECRYPTION property is set, V0 ignores it entirely
        /// — neither field is populated, because V0 never reads the
        /// DECRYPTION key.
        #[test]
        fn decryption_property_is_ignored_by_v0() {
            let mut map: BTreeMap<String, Value> = BTreeMap::new();
            map.insert(
                REQUIRES_IDENTITY_DECRYPTION_BOUNDED_KEY.to_string(),
                Value::U8(StorageKeyRequirements::MultipleReferenceToLatest as u8),
            );

            let config = DataContractConfigV0::get_contract_configuration_properties_v0(&map)
                .expect("should parse V0 config");

            assert!(
                config.requires_identity_encryption_bounded_key.is_none(),
                "V0 does not read the DECRYPTION property at all"
            );
            assert!(
                config.requires_identity_decryption_bounded_key.is_none(),
                "V0 consensus quirk: decryption field is NOT sourced from the DECRYPTION key"
            );
        }

        /// When BOTH properties are set, the ENCRYPTION value wins for both
        /// fields; the DECRYPTION property is ignored.
        #[test]
        fn encryption_wins_when_both_properties_set() {
            let mut map: BTreeMap<String, Value> = BTreeMap::new();
            map.insert(
                REQUIRES_IDENTITY_ENCRYPTION_BOUNDED_KEY.to_string(),
                Value::U8(StorageKeyRequirements::Unique as u8),
            );
            map.insert(
                REQUIRES_IDENTITY_DECRYPTION_BOUNDED_KEY.to_string(),
                Value::U8(StorageKeyRequirements::Multiple as u8),
            );

            let config = DataContractConfigV0::get_contract_configuration_properties_v0(&map)
                .expect("should parse V0 config");

            assert_eq!(
                config.requires_identity_encryption_bounded_key,
                Some(StorageKeyRequirements::Unique)
            );
            assert_eq!(
                config.requires_identity_decryption_bounded_key,
                Some(StorageKeyRequirements::Unique),
                "V0 consensus quirk: the DECRYPTION property is ignored"
            );
        }

        /// Sanity check: with neither property set, both fields stay `None`.
        #[test]
        fn neither_property_set_leaves_both_none() {
            let map: BTreeMap<String, Value> = BTreeMap::new();
            let config = DataContractConfigV0::get_contract_configuration_properties_v0(&map)
                .expect("should parse V0 config with defaults");
            assert!(config.requires_identity_encryption_bounded_key.is_none());
            assert!(config.requires_identity_decryption_bounded_key.is_none());
        }
    }

    mod bincode_roundtrip {
        use super::*;
        use bincode::config;

        #[test]
        fn v0_bincode_roundtrip_preserves_fields() {
            let cfg = config::standard();
            let original = DataContractConfig::V0(DataContractConfigV0 {
                can_be_deleted: true,
                readonly: true,
                keeps_history: true,
                documents_keep_history_contract_default: true,
                documents_mutable_contract_default: false,
                documents_can_be_deleted_contract_default: false,
                requires_identity_encryption_bounded_key: Some(StorageKeyRequirements::Unique),
                requires_identity_decryption_bounded_key: None,
            });
            let bytes = bincode::encode_to_vec(&original, cfg).expect("encode");
            let (decoded, _): (DataContractConfig, _) =
                bincode::decode_from_slice(&bytes, cfg).expect("decode");
            assert_eq!(decoded, original);
        }

        #[test]
        fn v1_bincode_roundtrip_preserves_sized_integer_types() {
            let cfg = config::standard();
            let original = DataContractConfig::V1(DataContractConfigV1 {
                can_be_deleted: false,
                readonly: false,
                keeps_history: false,
                documents_keep_history_contract_default: false,
                documents_mutable_contract_default: true,
                documents_can_be_deleted_contract_default: true,
                requires_identity_encryption_bounded_key: None,
                requires_identity_decryption_bounded_key: None,
                sized_integer_types: false,
            });
            let bytes = bincode::encode_to_vec(&original, cfg).expect("encode");
            let (decoded, _): (DataContractConfig, _) =
                bincode::decode_from_slice(&bytes, cfg).expect("decode");
            assert_eq!(decoded, original);
            // And sized_integer_types is correctly false on the decoded copy
            assert!(!decoded.sized_integer_types());
        }
    }

    mod from_value_tests {
        use super::*;
        use platform_value::platform_value;

        #[test]
        fn from_value_yields_default_for_empty_object() {
            // Empty object -> defaults; succeeds on the latest platform version
            let value = platform_value!({});
            let platform_version = PlatformVersion::latest();
            let cfg = DataContractConfig::from_value(value, platform_version)
                .expect("empty object should deserialize to defaults");
            // All booleans should match defaults
            assert_eq!(cfg.can_be_deleted(), DEFAULT_CONTRACT_CAN_BE_DELETED);
        }
    }

    mod get_contract_configuration_properties_tests {
        use super::*;
        use platform_value::Value;
        use std::collections::BTreeMap;

        fn make_contract_map(can_be_deleted: bool, readonly: bool) -> BTreeMap<String, Value> {
            let mut m = BTreeMap::new();
            m.insert(
                property::CAN_BE_DELETED.to_string(),
                Value::Bool(can_be_deleted),
            );
            m.insert(property::READONLY.to_string(), Value::Bool(readonly));
            m
        }

        #[test]
        fn reads_booleans_from_map() {
            let platform_version = PlatformVersion::latest();
            // Use distinct values for both fields so a key mix-up (reading
            // one field from the other's key) would fail the assertion.
            for (can_be_deleted, readonly) in [(true, false), (false, true)] {
                let contract = make_contract_map(can_be_deleted, readonly);
                let cfg = DataContractConfig::get_contract_configuration_properties(
                    &contract,
                    platform_version,
                )
                .expect("should parse config from map");
                assert_eq!(cfg.can_be_deleted(), can_be_deleted);
                assert_eq!(cfg.readonly(), readonly);
            }
        }

        #[test]
        fn missing_keys_fall_back_to_defaults() {
            let platform_version = PlatformVersion::latest();
            let empty: BTreeMap<String, Value> = BTreeMap::new();
            let cfg =
                DataContractConfig::get_contract_configuration_properties(&empty, platform_version)
                    .expect("should parse empty contract map");
            // Defaults preserved
            assert_eq!(cfg.can_be_deleted(), DEFAULT_CONTRACT_CAN_BE_DELETED);
            assert_eq!(cfg.keeps_history(), DEFAULT_CONTRACT_KEEPS_HISTORY);
        }

        #[test]
        fn non_bool_value_errors() {
            let platform_version = PlatformVersion::latest();
            let mut m: BTreeMap<String, Value> = BTreeMap::new();
            m.insert(
                property::CAN_BE_DELETED.to_string(),
                Value::Text("not-a-bool".to_string()),
            );
            let result =
                DataContractConfig::get_contract_configuration_properties(&m, platform_version);
            assert!(result.is_err());
        }
    }
}

#[cfg(all(
    test,
    feature = "json-conversion",
    feature = "value-conversion",
    feature = "serde-conversion"
))]
mod json_convertible_tests {
    use super::*;
    use crate::data_contract::config::v0::DataContractConfigV0;
    use crate::data_contract::storage_requirements::keys_for_document_type::StorageKeyRequirements;
    use platform_value::platform_value;
    use serde_json::json;

    /// Non-default values per field so the wire-shape assertion catches any
    /// silent zero-out / flip on round-trip.
    fn fixture() -> DataContractConfig {
        DataContractConfig::V0(DataContractConfigV0 {
            can_be_deleted: true,
            readonly: true,
            keeps_history: true,
            documents_keep_history_contract_default: true,
            documents_mutable_contract_default: false,
            documents_can_be_deleted_contract_default: false,
            requires_identity_encryption_bounded_key: Some(StorageKeyRequirements::Unique),
            requires_identity_decryption_bounded_key: Some(StorageKeyRequirements::Multiple),
        })
    }

    #[test]
    fn json_round_trip_with_full_wire_shape() {
        use crate::serialization::JsonConvertible;
        let original = fixture();
        let json = original.to_json().expect("to_json");
        // `requiresIdentity{En,De}cryptionBoundedKey` are `Option<StorageKeyRequirements>`
        // where `StorageKeyRequirements` is `#[repr(u8)]` with `Serialize_repr`
        // (Unique = 0, Multiple = 1). JSON has only one number type, so the
        // u8-ness of these fields is erased on the wire — the Value-path
        // assertion below uses `0u8` / `1u8` to lock in the sized variant.
        assert_eq!(
            json,
            json!({
                "$formatVersion": "0",
                "canBeDeleted": true,
                "readonly": true,
                "keepsHistory": true,
                "documentsKeepHistoryContractDefault": true,
                "documentsMutableContractDefault": false,
                "documentsCanBeDeletedContractDefault": false,
                "requiresIdentityEncryptionBoundedKey": 0,
                "requiresIdentityDecryptionBoundedKey": 1,
            })
        );
        let recovered = DataContractConfig::from_json(json).expect("from_json");
        assert_eq!(original, recovered);
    }

    #[test]
    fn value_round_trip_with_full_wire_shape() {
        use crate::serialization::ValueConvertible;
        let original = fixture();
        let value = original.to_object().expect("to_object");
        // `0u8` / `1u8`: `StorageKeyRequirements` is `#[repr(u8)]`, and
        // platform_value preserves sized variants (`Value::U8`, not `Value::U64`).
        assert_eq!(
            value,
            platform_value!({
                "$formatVersion": "0",
                "canBeDeleted": true,
                "readonly": true,
                "keepsHistory": true,
                "documentsKeepHistoryContractDefault": true,
                "documentsMutableContractDefault": false,
                "documentsCanBeDeletedContractDefault": false,
                "requiresIdentityEncryptionBoundedKey": 0u8,
                "requiresIdentityDecryptionBoundedKey": 1u8,
            })
        );
        let recovered = DataContractConfig::from_object(value).expect("from_object");
        assert_eq!(original, recovered);
    }
}
