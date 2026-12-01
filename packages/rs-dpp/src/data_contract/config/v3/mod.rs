use crate::data_contract::config;
use crate::data_contract::config::moderation::ContractModerationConfig;
use crate::data_contract::config::role::accessors::v0::ContractRoleV0Getters;
use crate::data_contract::config::role::ContractRole;
use crate::data_contract::config::v2::{DataContractConfigGettersV2, DataContractConfigV2};
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::class_methods::{
    consensus_or_protocol_data_contract_error, wide_integer_refusal,
};
use crate::data_contract::errors::DataContractError;
use crate::data_contract::storage_requirements::keys_for_document_type::StorageKeyRequirements;
#[cfg(feature = "json-conversion")]
use crate::serialization::json_safe_fields;
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_value::Value;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;

/// Config V3: V2 plus the contract's shared roles.
///
/// From the protocol version whose tables admit it, this is the config of every new contract,
/// with roles or not; the config version follows the platform version, not the config's
/// content.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Serialize, Deserialize, Decode, Encode, Debug, Clone, PartialEq, Eq, DecodeUntrusted)]
#[serde(rename_all = "camelCase", default)]
pub struct DataContractConfigV3 {
    /// Can the contract ever be deleted. If the contract is deleted, so should be all
    /// documents associated with it.
    pub can_be_deleted: bool,
    /// Is the contract mutable. Means that the document definitions can be changed or new
    /// document definitions can be added to the contract
    pub readonly: bool,
    /// Does the contract keep history when the contract itself changes
    pub keeps_history: bool,
    /// Do documents in the contract keep history. This is a default for all documents in
    /// the contract, but can be overridden by the document itself
    pub documents_keep_history_contract_default: bool,
    /// Are documents in the contract mutable? This is a default for all document types in
    /// the contract, but can be overridden by the document type config.
    pub documents_mutable_contract_default: bool,
    /// Can documents in the contract be deleted? This is a default for all document types in
    /// the contract, but can be overridden by the document types itself.
    pub documents_can_be_deleted_contract_default: bool,
    /// Encryption key storage requirements
    pub requires_identity_encryption_bounded_key: Option<StorageKeyRequirements>,
    /// Decryption key storage requirements
    pub requires_identity_decryption_bounded_key: Option<StorageKeyRequirements>,
    /// Use sized integer Rust types for `integer` property type based on validation rules
    pub sized_integer_types: bool,
    /// The moderation lists the contract keeps and who edits them, `None` for an unmoderated
    /// contract.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub moderation: Option<ContractModerationConfig>,
    /// The contract's shared roles, by name, which the `permissions` rules of its document
    /// types name as `@<name>`.
    #[serde(
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "deserialize_roles"
    )]
    pub roles: BTreeMap<String, ContractRole>,
}

/// The roles of a config, by name, each read on its own so that a refusal names the role.
fn deserialize_roles<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, ContractRole>, D::Error> {
    read_roles(BTreeMap::<String, Value>::deserialize(deserializer)?).map_err(D::Error::custom)
}

/// `declared`, each role read from its declaration; the refusal of one names it.
fn read_roles(declared: BTreeMap<String, Value>) -> Result<BTreeMap<String, ContractRole>, String> {
    declared
        .into_iter()
        .map(|(name, declaration)| {
            let role = read_role(&name, declaration)?;
            Ok((name, role))
        })
        .collect()
}

/// The role `name` read from `declaration`; the refusal names it.
fn read_role(name: &str, declaration: Value) -> Result<ContractRole, String> {
    platform_value::from_value::<ContractRole>(declaration).map_err(|error| {
        let reason = match error {
            platform_value::Error::SerdeDeserializationError(reason) => reason,
            error => error.to_string(),
        };
        format!("config.roles role \"{name}\" {reason}")
    })
}

/// The refusal of a role that does not read, `refusal` naming it: the error registration gives
/// a role the role grammar refuses, `InvalidContractStructure`.
fn unread_role_error(refusal: String) -> ProtocolError {
    consensus_or_protocol_data_contract_error(DataContractError::InvalidContractStructure(refusal))
}

/// Refuses `config`, a contract's config as written in the format `format_version`, when it
/// declares roles it cannot hold or one that does not read. A config below format 3 has no place
/// for roles, and its own read would drop them in silence: a `roles` key there is refused as not
/// supported, whatever it holds. In format 3 a role that does not read is refused with the error
/// registration gives a role the role grammar refuses ([`unread_role_error`]) rather than the
/// read's own. A config read from JSON or a platform value reads its roles before the contract is
/// registered; bytes carry them read, and registration refuses the same roles with the same
/// error. Every other refusal is left to the config's own read.
pub(in crate::data_contract) fn refuse_unread_roles(
    config: &Value,
    format_version: u16,
) -> Result<(), ProtocolError> {
    let roles = match config.get_optional_value(config::property::ROLES) {
        Ok(Some(roles)) if !roles.is_null() => roles,
        _ => return Ok(()),
    };
    if format_version < 3 {
        return Err(ProtocolError::NotSupported(format!(
            "contract roles are not supported in config version {format_version}: config \
             version 3 declares them"
        )));
    }
    let Value::Map(roles) = roles else {
        return Ok(());
    };
    for (name, declaration) in roles {
        let Some(name) = name.as_text() else {
            continue;
        };
        read_role(name, declaration.clone()).map_err(unread_role_error)?;
    }
    Ok(())
}

/// [`refuse_unread_roles`] for a config tagged with its format version, as a contract writes
/// it; one without a readable tag is left to the config's own read, which refuses it.
pub(in crate::data_contract) fn refuse_unread_tagged_roles(
    config: &Value,
) -> Result<(), ProtocolError> {
    let format_version = config
        .get_optional_value("$formatVersion")
        .ok()
        .flatten()
        .and_then(|tag| tag.as_text())
        .and_then(|tag| tag.parse::<u16>().ok());
    match format_version {
        Some(format_version) => refuse_unread_roles(config, format_version),
        None => Ok(()),
    }
}

/// Refuses `config` when one of its roles compares with an integer JSON cannot write
/// ([`wide_integer_refusal`]), with the error registration gives a role the role grammar
/// refuses ([`unread_role_error`]). Every read of a contract calls it, from JSON, a platform
/// value or bytes, a node's stored bytes included, which are read without registering the
/// contract again: so no role reads from one form that would not from another.
pub(in crate::data_contract) fn refuse_role_integers_json_cannot_write(
    config: &DataContractConfig,
) -> Result<(), ProtocolError> {
    for (name, role) in config.roles().into_iter().flatten() {
        if let Some(refusal) = wide_integer_refusal(role.target()) {
            return Err(unread_role_error(format!(
                "config.roles role \"{name}\" {refusal}"
            )));
        }
    }
    Ok(())
}

/// Trait representing getters for `DataContractConfigV3`
pub trait DataContractConfigGettersV3: DataContractConfigGettersV2 {
    /// The contract's shared roles, by name: `None` for every config below V3, which cannot
    /// declare any, so that a config sent without them is told apart from one keeping none.
    fn roles(&self) -> Option<&BTreeMap<String, ContractRole>>;
}

impl Default for DataContractConfigV3 {
    fn default() -> Self {
        DataContractConfigV2::default().into()
    }
}

impl DataContractConfigV3 {
    pub fn default_with_version() -> DataContractConfig {
        Self::default().into()
    }

    /// Retrieve contract configuration properties from a contract value map: the V2 properties
    /// plus the optional `roles` map.
    #[inline(always)]
    pub(super) fn get_contract_configuration_properties_v3(
        contract: &BTreeMap<String, Value>,
    ) -> Result<DataContractConfigV3, ProtocolError> {
        let v2 = DataContractConfigV2::get_contract_configuration_properties_v2(contract)?;
        let roles = contract
            .get(config::property::ROLES)
            .filter(|value| !value.is_null())
            .map(|value| {
                platform_value::from_value::<BTreeMap<String, Value>>(value.clone())
                    .map_err(ProtocolError::ValueError)
                    .and_then(|declared| read_roles(declared).map_err(unread_role_error))
            })
            .transpose()?
            .unwrap_or_default();
        Ok(DataContractConfigV3 { roles, ..v2.into() })
    }
}

impl From<DataContractConfigV2> for DataContractConfigV3 {
    fn from(value: DataContractConfigV2) -> Self {
        DataContractConfigV3 {
            can_be_deleted: value.can_be_deleted,
            readonly: value.readonly,
            keeps_history: value.keeps_history,
            documents_keep_history_contract_default: value.documents_keep_history_contract_default,
            documents_mutable_contract_default: value.documents_mutable_contract_default,
            documents_can_be_deleted_contract_default: value
                .documents_can_be_deleted_contract_default,
            requires_identity_encryption_bounded_key: value
                .requires_identity_encryption_bounded_key,
            requires_identity_decryption_bounded_key: value
                .requires_identity_decryption_bounded_key,
            sized_integer_types: value.sized_integer_types,
            moderation: value.moderation,
            roles: BTreeMap::new(),
        }
    }
}

impl From<DataContractConfigV3> for DataContractConfigV2 {
    /// Drops the roles. Only meant for a V3 that declares none.
    fn from(value: DataContractConfigV3) -> Self {
        DataContractConfigV2 {
            can_be_deleted: value.can_be_deleted,
            readonly: value.readonly,
            keeps_history: value.keeps_history,
            documents_keep_history_contract_default: value.documents_keep_history_contract_default,
            documents_mutable_contract_default: value.documents_mutable_contract_default,
            documents_can_be_deleted_contract_default: value
                .documents_can_be_deleted_contract_default,
            requires_identity_encryption_bounded_key: value
                .requires_identity_encryption_bounded_key,
            requires_identity_decryption_bounded_key: value
                .requires_identity_decryption_bounded_key,
            sized_integer_types: value.sized_integer_types,
            moderation: value.moderation,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_contract::config::v3::DataContractConfigGettersV3;
    use crate::data_contract::config::DataContractConfig;
    use crate::version::PlatformVersion;
    use platform_value::platform_value;
    use platform_version::version::mocks::v5_test::TEST_PLATFORM_V5;

    fn with_a_role() -> DataContractConfig {
        DataContractConfig::V3(DataContractConfigV3 {
            roles: BTreeMap::from([(
                "member".to_string(),
                platform_value::from_value::<ContractRole>(platform_value!({
                    "$formatVersion": "0",
                    "type": "deletableDocument",
                    "documentType": "member",
                    "findBy": { "identityId": "." },
                }))
                .expect("the role reads"),
            )]),
            ..DataContractConfigV3::default()
        })
    }

    /// A config V3 is tagged `"3"`, and its roles travel by name, each with its own format
    /// version.
    #[test]
    fn should_round_trip_a_config_v3_through_json() {
        let config = with_a_role();
        let json = serde_json::to_value(&config).expect("the config serializes");
        assert_eq!(json["$formatVersion"], "3");
        assert_eq!(json["roles"]["member"]["$formatVersion"], "0");
        assert_eq!(json["roles"]["member"]["documentType"], "member");
        let read_back: DataContractConfig =
            serde_json::from_value(json).expect("the config deserializes");
        assert_eq!(read_back, config);
        // A V3 without roles leaves the key out
        let empty = serde_json::to_value(DataContractConfig::V3(DataContractConfigV3::default()))
            .expect("the config serializes");
        assert!(empty.get("roles").is_none(), "{empty}");
    }

    /// Where the maximum config is below 3, a V3 is lowered to V2, which only one declaring no
    /// roles may be, since a config with roles is refused first; where it is 3, it stays.
    #[test]
    fn should_lower_a_config_v3_only_where_the_version_cannot_carry_it() {
        let latest = PlatformVersion::latest();
        let empty = DataContractConfig::V3(DataContractConfigV3::default());
        assert_eq!(
            empty
                .clone()
                .config_valid_for_platform_version(latest)
                .version(),
            2
        );
        assert_eq!(
            empty
                .config_valid_for_platform_version(&TEST_PLATFORM_V5)
                .version(),
            3
        );
        let roles = with_a_role();
        assert!(roles.ensure_admitted_by_platform_version(latest).is_err());
        assert!(roles
            .ensure_admitted_by_platform_version(&TEST_PLATFORM_V5)
            .is_ok());
        assert_eq!(
            roles
                .config_valid_for_platform_version(&TEST_PLATFORM_V5)
                .version(),
            3
        );
    }

    /// A role refused as it is read names itself, whichever way the config is read; the reads
    /// of a contract's config refuse it as registration refuses a role the grammar refuses,
    /// `InvalidContractStructure` (10231).
    #[test]
    fn should_name_the_role_a_config_read_refuses() {
        use crate::consensus::codes::ErrorWithCode;

        let refusal = "config.roles role \"member\" takes findBy \"identityId\" from \"$ownerId\"";
        let declaration = platform_value!({
            "$formatVersion": "0",
            "type": "deletableDocument",
            "documentType": "member",
            "findBy": { "identityId": "$ownerId" },
        });
        let config = platform_value!({
            "$formatVersion": "3",
            "roles": { "member": declaration.clone() },
        });
        let read = platform_value::from_value::<DataContractConfig>(config);
        assert!(
            read.as_ref()
                .is_err_and(|error| error.to_string().contains(refusal)),
            "{read:?}"
        );
        let assert_structure_error = |read: Result<DataContractConfig, ProtocolError>| match read {
            Err(ProtocolError::ConsensusError(error)) => {
                assert_eq!(error.code(), 10231, "{error:?}");
                assert!(error.to_string().contains(refusal), "{error}");
            }
            read => panic!("expected a contract structure error: {read:?}"),
        };
        assert_structure_error(DataContractConfig::from_value(
            platform_value!({ "roles": { "member": declaration.clone() } }),
            &TEST_PLATFORM_V5,
        ));
        let contract = BTreeMap::from([(
            config::property::ROLES.to_string(),
            platform_value!({ "member": declaration }),
        )]);
        assert_structure_error(
            DataContractConfigV3::get_contract_configuration_properties_v3(&contract)
                .map(DataContractConfig::V3),
        );
    }

    /// Declaring moderation keeps a V3 config V3, its roles included.
    #[test]
    fn should_keep_a_config_v3_and_its_roles_when_declaring_moderation() {
        let config = with_a_role().with_moderation(None);
        assert_eq!(config.version(), 3);
        assert!(config
            .roles()
            .is_some_and(|roles| roles.contains_key("member")));
    }
}
