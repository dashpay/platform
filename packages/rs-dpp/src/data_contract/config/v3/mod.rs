use crate::data_contract::config;
use crate::data_contract::config::moderation::ContractModerationConfig;
use crate::data_contract::config::v2::{DataContractConfigGettersV2, DataContractConfigV2};
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::storage_requirements::keys_for_document_type::StorageKeyRequirements;
#[cfg(feature = "json-conversion")]
use crate::serialization::{json_safe_fields, JsonSafeFields};
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_value::Value;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The declaration of one shared role, as the contract writes it: the grammar a document
/// type's `ownerRefersTo` takes, limited to what an identity can be found by in the same
/// contract. It is parsed with each document type that names it as the declaring type, so
/// the config keeps it as written.
#[derive(Serialize, Deserialize, Encode, Decode, Debug, Clone, PartialEq, DecodeUntrusted)]
#[serde(transparent)]
pub struct ContractRoleDeclaration(pub Value);

// The config derives `Eq`. A value decoded from bytes may hold a NaN, for which this equality is
// not reflexive. Nothing decides by it: an update compares the roles as the role grammar reads
// them (`validate_update` 3), and registration refuses a role the grammar does not read.
impl Eq for ContractRoleDeclaration {}

// Its JSON is the declaration's own, as the contract writes it.
#[cfg(feature = "json-conversion")]
impl JsonSafeFields for ContractRoleDeclaration {}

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
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub roles: BTreeMap<String, ContractRoleDeclaration>,
}

/// Trait representing getters for `DataContractConfigV3`
pub trait DataContractConfigGettersV3: DataContractConfigGettersV2 {
    /// The contract's shared roles, by name: `None` for every config below V3, which cannot
    /// declare any, so that a config sent without them is told apart from one keeping none.
    fn roles(&self) -> Option<&BTreeMap<String, ContractRoleDeclaration>>;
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
                platform_value::from_value::<BTreeMap<String, ContractRoleDeclaration>>(
                    value.clone(),
                )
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
