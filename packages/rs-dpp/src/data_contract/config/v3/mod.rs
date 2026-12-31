use crate::data_contract::config;
use crate::data_contract::config::fee_shares::ContractFeeShares;
use crate::data_contract::config::moderation::ContractModerationConfig;
use crate::data_contract::config::role::ContractRole;
use crate::data_contract::config::v2::{DataContractConfigGettersV2, DataContractConfigV2};
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::class_methods::consensus_or_protocol_data_contract_error;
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

/// Config V3: V2 plus the contract's shared roles and its fee shares.
///
/// Admitted from protocol version 16, whose default config stays V2: a contract carries a V3
/// config where it sends one, and a config read without a format version is read as V3 only
/// where it declares roles or fee shares.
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
    /// The shares of the contract's owner fee pot and who gets them, `None` for a contract
    /// whose owner pot stays its owner's. Last in the layout. Fee shares exist from protocol
    /// version 16: before it a contract create or update declaring them is refused as not
    /// active.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fee_shares: Option<ContractFeeShares>,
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
        return Err(ProtocolError::NotSupported(roles_not_supported(
            format_version,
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

/// Why a config of format `format_version`, below 3, declaring roles is refused: it has no place
/// for them, and reading it would drop them in silence.
pub(in crate::data_contract) fn roles_not_supported(format_version: u16) -> String {
    format!(
        "contract roles are not supported in config version {format_version}: config version 3 \
         declares them"
    )
}

/// Refuses `config`, a contract's config as written in the format `format_version`, when it
/// declares fee shares it cannot hold: a config below format 3 has no place for them, and its
/// own read would drop them in silence, so a non-null `feeShares` key there is refused as not
/// supported, whatever it holds. In format 3 the declaration is left to the config's own read.
pub(in crate::data_contract) fn refuse_unread_fee_shares(
    config: &Value,
    format_version: u16,
) -> Result<(), ProtocolError> {
    let declares_fee_shares = matches!(
        config.get_optional_value(config::property::FEE_SHARES),
        Ok(Some(fee_shares)) if !fee_shares.is_null()
    );
    if declares_fee_shares && format_version < 3 {
        return Err(ProtocolError::NotSupported(fee_shares_not_supported(
            format_version,
        )));
    }
    Ok(())
}

/// Why a config of format `format_version`, below 3, declaring fee shares is refused: it has
/// no place for them, and reading it would drop them in silence.
pub(in crate::data_contract) fn fee_shares_not_supported(format_version: u16) -> String {
    format!(
        "contract fee shares are not supported in config version {format_version}: config \
         version 3 declares them"
    )
}

/// [`refuse_unread_roles`] and [`refuse_unread_fee_shares`] for a config tagged with its format
/// version, as a contract writes it; one without a readable tag is left to the config's own
/// read, which refuses it.
pub(in crate::data_contract) fn refuse_unread_tagged_declarations(
    config: &Value,
) -> Result<(), ProtocolError> {
    let format_version = config
        .get_optional_value("$formatVersion")
        .ok()
        .flatten()
        .and_then(|tag| tag.as_text())
        .and_then(|tag| tag.parse::<u16>().ok());
    match format_version {
        Some(format_version) => {
            refuse_unread_roles(config, format_version)?;
            refuse_unread_fee_shares(config, format_version)
        }
        None => Ok(()),
    }
}

/// Trait representing getters for `DataContractConfigV3`
pub trait DataContractConfigGettersV3: DataContractConfigGettersV2 {
    /// The contract's shared roles, by name: `None` for every config below V3, which cannot
    /// declare any, so that a config sent without them is told apart from one keeping none.
    fn roles(&self) -> Option<&BTreeMap<String, ContractRole>>;

    /// The contract's fee shares declaration: `None` for a config that declares none, every
    /// config below V3 among them, which cannot declare any.
    fn fee_shares(&self) -> Option<&ContractFeeShares>;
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
    /// plus the optional `roles` map and the optional `feeShares` declaration.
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
        let fee_shares = contract
            .get(config::property::FEE_SHARES)
            .filter(|value| !value.is_null())
            .map(|value| {
                platform_value::from_value::<ContractFeeShares>(value.clone())
                    .map_err(ProtocolError::ValueError)
            })
            .transpose()?;
        Ok(DataContractConfigV3 {
            roles,
            fee_shares,
            ..v2.into()
        })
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
            fee_shares: None,
        }
    }
}

impl From<DataContractConfigV3> for DataContractConfigV2 {
    /// Drops the roles and the fee shares. Only meant for a V3 that declares neither.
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
    use crate::data_contract::config::fee_shares::accessors::v0::ContractFeeSharesV0Getters;
    use crate::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
    use crate::data_contract::config::fee_shares::{
        ContractFeeShareAllocation, FeeShareReleaseRule, GradualFeeShareRelease,
    };
    use crate::data_contract::config::v1::DataContractConfigGettersV1;
    use crate::data_contract::config::v3::DataContractConfigGettersV3;
    use crate::data_contract::config::DataContractConfig;
    use crate::version::PlatformVersion;
    use platform_value::{platform_value, Identifier};

    fn with_a_role() -> DataContractConfig {
        DataContractConfig::V3(DataContractConfigV3 {
            roles: BTreeMap::from([(
                "member".to_string(),
                platform_value::from_value::<ContractRole>(platform_value!({
                    "$formatVersion": "0",
                    "documentType": "member",
                    "findBy": { "identityId": "$actorId" },
                }))
                .expect("the role reads"),
            )]),
            ..DataContractConfigV3::default()
        })
    }

    /// The bytes a config V3 writes, pinned: moderation off and two roles, a lookup bounded by a
    /// `where` and a by-id leaf in another contract. A field of the config or of a role reordered,
    /// added before another or removed changes them, which a round trip does not see.
    #[test]
    fn should_encode_a_config_v3_as_pinned() {
        use platform_serialization::PLATFORM_BINCODE_CONFIG;
        let role = |declaration| {
            platform_value::from_value::<ContractRole>(declaration).expect("the role reads")
        };
        let config = DataContractConfig::V3(DataContractConfigV3 {
            roles: BTreeMap::from([
                (
                    "editor".to_string(),
                    role(platform_value!({
                        "$formatVersion": "0",
                        "documentType": "member",
                        "findBy": { "identityId": "$actorId" },
                        "where": { "rank": { "in": [1, 2] } },
                    })),
                ),
                (
                    "projectOwner".to_string(),
                    role(platform_value!({
                        "$formatVersion": "0",
                        "contractId": "CUjAw7eD64wmaznNrfC5sKdn4Lpr1wBvWKMjGLrmEs5h",
                        "documentType": "project",
                        "findBy": { "$id": "projectId" },
                        "where": { "$ownerId": "$actorId" },
                    })),
                ),
            ]),
            ..DataContractConfigV3::default()
        });
        let bytes = bincode::encode_to_vec(&config, PLATFORM_BINCODE_CONFIG).expect("encodes");
        assert_eq!(hex::encode(&bytes), GOLDEN_CONFIG_V3);
        let (decoded, read): (DataContractConfig, usize) =
            bincode::decode_from_slice(&bytes, PLATFORM_BINCODE_CONFIG).expect("decodes");
        assert_eq!(read, bytes.len());
        assert_eq!(decoded, config);
    }

    /// Format 3 (`03`); V2's fields: not deletable, not readonly, no history, documents not
    /// keeping history, mutable and deletable by default (`000000000101`), no key requirements
    /// (`0000`), sized integer types (`01`); no moderation (`00`); two roles by name, `editor`
    /// then `projectOwner`, each a role of format 0 as `GOLDEN_MEMBER_ROLE` reads one: `editor`
    /// declares `documentType`, `findBy` and `where` (mask `1c`), its `in` two integers;
    /// `projectOwner` declares `contractId` too (mask `1e`), written as text (`00`, 44
    /// characters); no fee shares (`00`), the last byte.
    const GOLDEN_CONFIG_V3: &str = "03000000000101000001000206656469746f72001c066d656d626572010a6964656e7469747949640008246163746f724964010472616e6b0102020100010100020c70726f6a6563744f776e6572001e002c43556a41773765443634776d617a6e4e72664335734b646e344c707231774276574b4d6a474c726d457335680770726f6a6563740103246964000970726f6a65637449640108246f776e657249640008246163746f72496400";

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
        let version_15 = PlatformVersion::get(15).expect("protocol version 15");
        let empty = DataContractConfig::V3(DataContractConfigV3::default());
        assert_eq!(
            empty
                .clone()
                .config_valid_for_platform_version(version_15)
                .version(),
            2
        );
        assert_eq!(
            empty
                .config_valid_for_platform_version(PlatformVersion::latest())
                .version(),
            3
        );
        let roles = with_a_role();
        assert!(roles
            .ensure_admitted_by_platform_version(version_15)
            .is_err());
        assert!(roles
            .ensure_admitted_by_platform_version(PlatformVersion::latest())
            .is_ok());
        assert_eq!(
            roles
                .config_valid_for_platform_version(PlatformVersion::latest())
                .version(),
            3
        );
    }

    /// A role refused as it is read, one of a shape the reference grammar does not have, names
    /// itself, whichever way the config is read; the reads of a contract's config refuse it as
    /// registration refuses a role, `InvalidContractStructure` (10231).
    #[test]
    fn should_name_the_role_a_config_read_refuses() {
        use crate::consensus::codes::ErrorWithCode;

        let refusal = "config.roles role \"member\" at `findBy`";
        let declaration = platform_value!({
            "$formatVersion": "0",
            "documentType": "member",
            "findBy": { "identityId": 3 },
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
            PlatformVersion::latest(),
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

    /// A config value without a format version, as the contract factory reads one, is read as
    /// the default config of the platform version, except one declaring roles: from protocol
    /// version 16 that one is read as a config V3 with its roles, and one declaring none as the
    /// default, a V2. Protocol version 15, which admits no config V3, refuses the roles.
    #[test]
    fn should_read_a_config_value_declaring_roles_as_version_3_where_admitted() {
        let latest = PlatformVersion::latest();
        let declaring = platform_value!({
            "roles": { "member": {
                "$formatVersion": "0",
                "documentType": "member",
                "findBy": { "identityId": "$actorId" },
            } },
        });
        let read = DataContractConfig::from_value(declaring.clone(), latest)
            .expect("the latest version reads the roles");
        assert_eq!(read, with_a_role());
        let plain = DataContractConfig::from_value(platform_value!({}), latest)
            .expect("the latest version reads a config");
        assert_eq!(plain.version(), 2);
        let version_15 = PlatformVersion::get(15).expect("protocol version 15");
        assert!(matches!(
            DataContractConfig::from_value(declaring, version_15),
            Err(ProtocolError::NotSupported(message)) if message.contains("roles")
        ));
    }

    /// A contract's map read for its config picks the config version as a config value does:
    /// from protocol version 16 a map declaring roles is read as a config V3 keeping them, and
    /// one declaring none as the default, a V2. Protocol version 15 refuses the roles.
    #[test]
    fn should_read_a_contract_map_declaring_roles_as_version_3_where_admitted() {
        let latest = PlatformVersion::latest();
        let declaring = BTreeMap::from([(
            config::property::ROLES.to_string(),
            platform_value!({ "member": {
                "$formatVersion": "0",
                "documentType": "member",
                "findBy": { "identityId": "$actorId" },
            } }),
        )]);
        let read = DataContractConfig::get_contract_configuration_properties(&declaring, latest)
            .expect("the latest version reads the roles");
        assert_eq!(read.version(), 3);
        assert_eq!(read.roles(), with_a_role().roles());
        let plain =
            DataContractConfig::get_contract_configuration_properties(&BTreeMap::new(), latest)
                .expect("the latest version reads a config");
        assert_eq!(plain.version(), 2);
        let version_15 = PlatformVersion::get(15).expect("protocol version 15");
        assert!(matches!(
            DataContractConfig::get_contract_configuration_properties(&declaring, version_15),
            Err(ProtocolError::NotSupported(message)) if message.contains("roles")
        ));
    }

    /// A config below version 3 has no place for roles. Every way a config is read refuses one
    /// sent with a non-null `roles` key, as the contract's value readers do, rather than reading
    /// the config without its roles: alone from JSON or a platform value, and inside a contract's
    /// serialization format from either. `roles: null` declares none; a config V3 keeps them.
    #[cfg(all(feature = "json-conversion", feature = "value-conversion"))]
    #[test]
    fn should_refuse_roles_below_config_version_3_on_every_read() {
        use crate::data_contract::serialized_version::DataContractInSerializationFormat;
        use crate::serialization::{JsonConvertible, ValueConvertible};
        use crate::tests::fixtures::document_permissions::{
            contract_json, find_by_identity, versioned_role,
        };
        use serde_json::json;

        let roles = json!({ "member": versioned_role(find_by_identity("member")) });
        let config = |format_version: &str, roles: serde_json::Value| json!({ "$formatVersion": format_version, "roles": roles });
        let contract = |config: serde_json::Value| {
            let mut contract = contract_json(
                json!({}),
                serde_json::Value::Null,
                json!({
                    "member": {
                        "type": "object",
                        "properties": { "identityId": { "type": "identifier", "position": 0 } },
                        "additionalProperties": false
                    }
                }),
            );
            contract["config"] = config;
            contract
        };
        // Every read, refusing a roles key below version 3 when `roles` is given
        let reads = |config: serde_json::Value| -> Vec<(&str, Result<(), String>)> {
            let value = platform_value::to_value(&config).expect("the JSON converts");
            let contract = contract(config.clone());
            let contract_value = platform_value::to_value(&contract).expect("the JSON converts");
            vec![
                (
                    "from_json",
                    DataContractConfig::from_json(config)
                        .map(drop)
                        .map_err(|error| error.to_string()),
                ),
                (
                    "from_object",
                    DataContractConfig::from_object(value)
                        .map(drop)
                        .map_err(|error| error.to_string()),
                ),
                (
                    "the contract format from JSON",
                    serde_json::from_value::<DataContractInSerializationFormat>(contract)
                        .map(drop)
                        .map_err(|error| error.to_string()),
                ),
                (
                    "the contract format from a value",
                    platform_value::from_value::<DataContractInSerializationFormat>(contract_value)
                        .map(drop)
                        .map_err(|error| error.to_string()),
                ),
            ]
        };
        for format_version in ["0", "1", "2"] {
            for (read, result) in reads(config(format_version, roles.clone())) {
                let refusal = result.expect_err(&format!(
                    "config {format_version}, {read}: expected the roles to be refused"
                ));
                assert!(
                    refusal.contains(&format!(
                        "contract roles are not supported in config version {format_version}"
                    )),
                    "config {format_version}, {read}: {refusal}"
                );
            }
            // `roles: null` declares none, and the config reads
            for (read, result) in reads(config(format_version, serde_json::Value::Null)) {
                result.unwrap_or_else(|error| {
                    panic!("config {format_version}, {read}: expected it to read: {error}")
                });
            }
        }
        for (read, result) in reads(config("3", roles)) {
            result.unwrap_or_else(|error| panic!("config 3, {read}: expected it to read: {error}"));
        }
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

    /// Declaring fee shares raises a config below V3 to V3, the only version that holds them,
    /// keeping what it held; given none, a config below V3 stays as it is. A V3 config stays
    /// V3 either way, its roles kept.
    #[test]
    fn should_raise_a_config_to_v3_only_when_it_declares_fee_shares() {
        let lower_configs = [
            DataContractConfig::V0(Default::default()),
            DataContractConfig::V1(Default::default()),
            DataContractConfig::V2(Default::default()),
        ];
        for lower in lower_configs {
            assert_eq!(lower.clone().with_fee_shares(None), lower);

            let declaring = lower.clone().with_fee_shares(Some(fee_shares()));
            assert_eq!(declaring.version(), 3);
            assert_eq!(declaring.fee_shares(), Some(&fee_shares()));
            assert!(declaring.roles().is_some_and(|roles| roles.is_empty()));
            assert_eq!(declaring.moderation(), lower.moderation());
            assert_eq!(declaring.sized_integer_types(), lower.sized_integer_types());
            // Once raised it stays V3, with or without the declaration.
            let cleared = declaring.with_fee_shares(None);
            assert_eq!(cleared.version(), 3);
            assert_eq!(cleared.fee_shares(), None);
        }

        let declaring = with_a_role().with_fee_shares(Some(fee_shares()));
        assert_eq!(declaring.version(), 3);
        assert_eq!(declaring.fee_shares(), Some(&fee_shares()));
        assert!(declaring
            .roles()
            .is_some_and(|roles| roles.contains_key("member")));
        assert_eq!(declaring.with_fee_shares(None), with_a_role());
    }

    fn fee_shares() -> ContractFeeShares {
        ContractFeeShares::V0(ContractFeeSharesV0 {
            total: 1_000_000,
            locked_until: Some(1_798_761_600_000),
            allocations: vec![
                ContractFeeShareAllocation {
                    identity: Identifier::new([1; 32]),
                    shares: 600_000,
                    release: None,
                },
                ContractFeeShareAllocation {
                    identity: Identifier::new([2; 32]),
                    shares: 400_000,
                    release: Some(FeeShareReleaseRule::Gradual(GradualFeeShareRelease {
                        start: 1_798_761_600_000,
                        first_release: 1_830_297_600_000,
                        end: 1_924_992_000_000,
                    })),
                },
            ],
        })
    }

    fn fee_shares_json() -> serde_json::Value {
        serde_json::to_value(fee_shares()).expect("the declaration serializes")
    }

    fn fee_shares_value() -> Value {
        platform_value::to_value(fee_shares()).expect("the declaration converts")
    }

    fn with_fee_shares() -> DataContractConfig {
        DataContractConfig::V3(DataContractConfigV3 {
            fee_shares: Some(fee_shares()),
            ..DataContractConfigV3::default()
        })
    }

    /// A config V3 with fee shares travels through JSON as written, `feeShares` in camel case
    /// with its own format version, and through bincode with the declaration last. A config
    /// without fee shares leaves the key out.
    #[test]
    fn should_round_trip_a_config_v3_with_fee_shares_through_json_and_bincode() {
        use platform_serialization::PLATFORM_BINCODE_CONFIG;

        let config = with_fee_shares();
        let json = serde_json::to_value(&config).expect("the config serializes");
        assert_eq!(json["$formatVersion"], "3");
        assert_eq!(json["feeShares"], fee_shares_json());
        assert_eq!(json["feeShares"]["$formatVersion"], "0");
        assert_eq!(json["feeShares"]["total"], 1_000_000);
        assert_eq!(json["feeShares"]["lockedUntil"], 1_798_761_600_000u64);
        let allocations = &json["feeShares"]["allocations"];
        assert_eq!(
            allocations[0],
            serde_json::json!({ "identity": Identifier::new([1; 32]), "shares": 600_000 })
        );
        assert_eq!(allocations[1]["release"]["type"], "gradual");
        assert_eq!(
            allocations[1]["release"]["firstRelease"],
            1_830_297_600_000u64
        );
        let read_back: DataContractConfig =
            serde_json::from_value(json).expect("the config deserializes");
        assert_eq!(read_back, config);
        assert_eq!(
            read_back.fee_shares().map(|fee_shares| fee_shares.total()),
            Some(1_000_000)
        );

        let value = platform_value::to_value(&config).expect("the config converts");
        let from_value: DataContractConfig =
            platform_value::from_value(value).expect("the config reads");
        assert_eq!(from_value, config);

        let bytes = bincode::encode_to_vec(&config, PLATFORM_BINCODE_CONFIG).expect("encodes");
        let (decoded, read): (DataContractConfig, usize) =
            bincode::decode_from_slice(&bytes, PLATFORM_BINCODE_CONFIG).expect("decodes");
        assert_eq!(read, bytes.len());
        assert_eq!(decoded, config);
        // The declaration is the last thing the config writes: a config without it writes the
        // same bytes up to its last one, which says whether fee shares follow
        let without = bincode::encode_to_vec(
            DataContractConfig::V3(DataContractConfigV3::default()),
            PLATFORM_BINCODE_CONFIG,
        )
        .expect("encodes");
        let (last, before) = without.split_last().expect("a config writes bytes");
        assert_eq!(*last, 0);
        assert_eq!(&bytes[..before.len()], before);
        assert_eq!(bytes[before.len()], 1);

        let empty = serde_json::to_value(DataContractConfig::V3(DataContractConfigV3::default()))
            .expect("the config serializes");
        assert!(empty.get("feeShares").is_none(), "{empty}");
        assert!(DataContractConfig::V3(DataContractConfigV3::default())
            .fee_shares()
            .is_none());
    }

    /// The bytes a config V3 declaring fee shares writes, pinned, as state holds them from
    /// protocol version 16: a field of the config or of the declaration reordered, added
    /// before another or removed changes them, which a round trip does not see.
    #[test]
    fn should_encode_a_config_v3_with_fee_shares_as_pinned() {
        use platform_serialization::PLATFORM_BINCODE_CONFIG;
        let config = with_fee_shares();
        let bytes = bincode::encode_to_vec(&config, PLATFORM_BINCODE_CONFIG).expect("encodes");
        assert_eq!(hex::encode(&bytes), GOLDEN_CONFIG_V3_WITH_FEE_SHARES);
        let (decoded, read): (DataContractConfig, usize) = bincode::decode_from_slice(
            &hex::decode(GOLDEN_CONFIG_V3_WITH_FEE_SHARES).expect("hex"),
            PLATFORM_BINCODE_CONFIG,
        )
        .expect("decodes");
        assert_eq!(read, bytes.len());
        assert_eq!(decoded, config);
        assert_eq!(decoded.fee_shares(), Some(&fee_shares()));
    }

    /// Format 3 (`03`); V2's fields as in `GOLDEN_CONFIG_V3` (`000000000101`, `0000`, `01`);
    /// no moderation (`00`); no roles (`00`); fee shares (`01`), the declaration of format 0
    /// (`00`): the total 1,000,000 (`fc000f4240`); locked until 1,798,761,600,000 (`01`,
    /// `fd000001a2ce8bd400`); two allocations (`02`): 32 bytes of `01`, 600,000 shares
    /// (`fc000927c0`), no release rule (`00`); 32 bytes of `02`, 400,000 shares
    /// (`fc00061a80`), a release rule (`01`) of the kind gradual (`00`) with its start, first
    /// release and end.
    const GOLDEN_CONFIG_V3_WITH_FEE_SHARES: &str = "030000000001010000010000\
        0100fc000f424001fd000001a2ce8bd40002\
        0101010101010101010101010101010101010101010101010101010101010101fc000927c000\
        0202020202020202020202020202020202020202020202020202020202020202fc00061a80\
        0100fd000001a2ce8bd400fd000001aa263d0000fd000001c03276e000";

    /// A config value without a format version declaring fee shares is read as a config V3
    /// keeping them, from protocol version 16; protocol version 15, which admits no config
    /// V3, refuses them rather than reading the config without them.
    #[test]
    fn should_read_a_config_value_declaring_fee_shares_as_version_3_where_admitted() {
        let latest = PlatformVersion::latest();
        let declaring = platform_value!({ "feeShares": fee_shares_value() });
        let read = DataContractConfig::from_value(declaring.clone(), latest)
            .expect("the latest version reads the fee shares");
        assert_eq!(read, with_fee_shares());
        let contract =
            BTreeMap::from([(config::property::FEE_SHARES.to_string(), fee_shares_value())]);
        let from_map = DataContractConfig::get_contract_configuration_properties(&contract, latest)
            .expect("the latest version reads the fee shares");
        assert_eq!(from_map, with_fee_shares());
        let version_15 = PlatformVersion::get(15).expect("protocol version 15");
        assert!(matches!(
            DataContractConfig::from_value(declaring, version_15),
            Err(ProtocolError::NotSupported(message)) if message.contains("fee shares")
        ));
        assert!(matches!(
            DataContractConfig::get_contract_configuration_properties(&contract, version_15),
            Err(ProtocolError::NotSupported(message)) if message.contains("fee shares")
        ));
        assert!(matches!(
            with_fee_shares().ensure_admitted_by_platform_version(version_15),
            Err(ProtocolError::NotSupported(message)) if message.contains("fee shares")
        ));
        assert!(with_fee_shares()
            .ensure_admitted_by_platform_version(latest)
            .is_ok());
    }

    /// A config below version 3 has no place for fee shares: a read of one sent with a
    /// non-null `feeShares` key refuses it rather than reading the config without them.
    /// `feeShares: null` declares none.
    #[test]
    fn should_refuse_fee_shares_below_config_version_3_on_every_read() {
        for format_version in ["0", "1", "2"] {
            let config = serde_json::json!({
                "$formatVersion": format_version,
                "feeShares": fee_shares_json(),
            });
            let refusal =
                format!("contract fee shares are not supported in config version {format_version}");
            let from_json = serde_json::from_value::<DataContractConfig>(config.clone())
                .expect_err("the fee shares are refused");
            assert!(from_json.to_string().contains(&refusal), "{from_json}");
            let value = platform_value::to_value(&config).expect("the JSON converts");
            let from_value = platform_value::from_value::<DataContractConfig>(value.clone())
                .expect_err("the fee shares are refused");
            assert!(from_value.to_string().contains(&refusal), "{from_value}");
            assert!(matches!(
                refuse_unread_tagged_declarations(&value),
                Err(ProtocolError::NotSupported(message)) if message.contains(&refusal)
            ));
            let declaring_none = serde_json::json!({
                "$formatVersion": format_version,
                "feeShares": null,
            });
            serde_json::from_value::<DataContractConfig>(declaring_none)
                .expect("a null declares none");
        }
    }

    /// A patch adding fee shares takes the config to version 3, the first that holds them, and
    /// a null takes them away again.
    #[test]
    fn should_patch_fee_shares_into_a_config_of_version_3() {
        let stored = DataContractConfig::V2(DataContractConfigV2::default());
        let patched = stored
            .patched_with(platform_value!({ "feeShares": fee_shares_value() }))
            .expect("the patch applies");
        assert_eq!(patched, with_fee_shares());
        let cleared = patched
            .patched_with(platform_value!({ "feeShares": null }))
            .expect("the patch applies");
        assert_eq!(cleared.version(), 3);
        assert!(cleared.fee_shares().is_none());
    }
}
