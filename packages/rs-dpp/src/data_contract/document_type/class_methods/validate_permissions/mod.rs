//! The registration checks of document permissions, versioned on `validate_permissions`: a
//! document type's rules against the type, and the rules and the contract's shared roles
//! against the contract's other types. `None` refuses nothing, on versions that parse no
//! permissions.

mod facts;
mod role_leaves;
mod v0;

pub use role_leaves::{
    role_source_error, role_where_referenced_side_error, where_referenced_side_unread_error,
    RoleWhereEntry, RoleWhereRefusal,
};

use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::class_methods::consensus_or_protocol_data_contract_error;
use crate::data_contract::document_type::class_methods::try_from_schema::typed_properties::TypedSource;
use crate::data_contract::document_type::class_methods::try_from_schema::ContractDefinitions;
use crate::data_contract::document_type::v2::DocumentTypeV2;
use crate::data_contract::document_type::DocumentType;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_value::{Identifier, Value};
use std::collections::BTreeMap;

/// The registration checks of `document_type`'s permissions against the type itself, under
/// full validation, versioned on `validate_permissions`.
#[allow(clippy::too_many_arguments)]
pub(in crate::data_contract::document_type::class_methods) fn validate_document_type_permissions(
    document_type: &DocumentTypeV2,
    type_name: &str,
    schema_defs: Option<&BTreeMap<String, Value>>,
    typed: Option<TypedSource<'_>>,
    data_contract_system_version: u16,
    contract_config_version: u16,
    platform_version: &PlatformVersion,
) -> Result<(), ProtocolError> {
    match platform_version
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .validate_permissions
    {
        Some(0) => v0::validate_document_type_permissions_v0(
            document_type,
            type_name,
            schema_defs,
            typed,
            data_contract_system_version,
            contract_config_version,
            platform_version,
        )
        .map_err(consensus_or_protocol_data_contract_error),
        // Only parser generation 5 reaches this check, and a table selecting it selects a
        // generation here: anything else is a mis-built table, an internal error
        None => Err(ProtocolError::UnknownVersionError(
            "validate_permissions is not active at a protocol version whose parser reads \
             permissions"
                .to_string(),
        )),
        Some(version) => Err(ProtocolError::UnknownVersionMismatch {
            method: "validate_document_type_permissions".to_string(),
            known_versions: vec![0],
            received: version,
        }),
    }
}

/// The contract-wide registration checks of document permissions, versioned on
/// `validate_permissions`: `None` refuses nothing, on versions that parse no permissions.
/// `data_contract_system_version` and `schema_defs` are the contract's own, which the role
/// checks read its types by.
pub(in crate::data_contract) fn validate_contract_permissions(
    document_types: &BTreeMap<String, DocumentType>,
    config: &DataContractConfig,
    data_contract_id: Identifier,
    data_contract_system_version: u16,
    schema_defs: Option<&BTreeMap<String, Value>>,
    definitions: Option<ContractDefinitions<'_>>,
    platform_version: &PlatformVersion,
) -> Result<(), ProtocolError> {
    match platform_version
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .validate_permissions
    {
        None => Ok(()),
        Some(0) => {
            let compiled_roles = v0::contract::compiled_roles(config, platform_version)?;
            v0::contract::validate_contract_permissions_v0(
                document_types,
                config,
                &compiled_roles,
                data_contract_id,
                data_contract_system_version,
                schema_defs,
                definitions,
                v0::contract::permission_aggregate_grammar(platform_version)?,
                platform_version,
            )
            .map_err(consensus_or_protocol_data_contract_error)
        }
        // Only a mis-built table selects an unknown generation: an internal error
        Some(version) => Err(ProtocolError::UnknownVersionMismatch {
            method: "validate_contract_permissions".to_string(),
            known_versions: vec![0],
            received: version,
        }),
    }
}
