//! The registration checks of document permissions, versioned on `validate_permissions`: a
//! document type's rules against the type, and the rules and the contract's shared roles
//! against the contract's other types. `None` refuses nothing, on versions that parse no
//! permissions.

mod facts;
mod role_leaves;
mod v0;

pub(in crate::data_contract) use facts::{changes_hands, writer_reference_leaf_membership};
pub use role_leaves::{
    role_source_error, role_where_referenced_side_error, where_referenced_side_unread_error,
    RoleWhereEntry, RoleWhereRefusal,
};

use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::class_methods::compile_role::RoleCompilations;
use crate::data_contract::document_type::class_methods::consensus_or_protocol_data_contract_error;
use crate::data_contract::document_type::class_methods::try_from_schema::typed_properties::TypedSource;
use crate::data_contract::document_type::class_methods::try_from_schema::ContractDefinitions;
use crate::data_contract::document_type::permissions::RoleTarget;
use crate::data_contract::document_type::v2::DocumentTypeV2;
use crate::data_contract::document_type::DocumentType;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_value::{Identifier, Value};
use std::collections::BTreeMap;

/// Why the role `target`, declared in the contract `contract_id`, repeats an operand of one of
/// its lists, `None` when it repeats none: the contract-wide check every declared role meets,
/// versioned on `validate_permissions`. `None` refuses nothing, on versions that parse no
/// permissions. Read by the access view of a shortcut type, whose derived role names the writer
/// one way where the declaration may name it two.
pub(in crate::data_contract) fn role_operand_refusal(
    target: &RoleTarget,
    contract_id: Identifier,
    platform_version: &PlatformVersion,
) -> Result<Option<String>, ProtocolError> {
    match platform_version
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .validate_permissions
    {
        None => Ok(None),
        Some(0) => Ok(v0::contract::repeated_operand_error(target, contract_id)
            .map(|reason| format!("declares a reference {reason}"))),
        Some(version) => Err(ProtocolError::UnknownVersionMismatch {
            method: "role_operand_refusal".to_string(),
            known_versions: vec![0],
            received: version,
        }),
    }
}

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

/// The limits of the shared roles `config` declares that are judged before any is compiled,
/// under full validation, versioned on `validate_permissions`: `None` refuses nothing, on
/// versions that parse no permissions. A build runs it before it parses a document type, so a
/// role past them is refused without being compiled.
pub(in crate::data_contract) fn validate_declared_roles(
    config: &DataContractConfig,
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
        Some(0) => v0::contract::validate_declared_roles_v0(config, platform_version)
            .map_err(consensus_or_protocol_data_contract_error),
        // Only a mis-built table selects an unknown generation: an internal error
        Some(version) => Err(ProtocolError::UnknownVersionMismatch {
            method: "validate_declared_roles".to_string(),
            known_versions: vec![0],
            received: version,
        }),
    }
}

/// The contract-wide registration checks of document permissions, versioned on
/// `validate_permissions`: `None` refuses nothing, on versions that parse no permissions.
/// `data_contract_system_version` and `schema_defs` are the contract's own, which the role
/// checks read its types by; `roles` holds the shared roles the parse of its document types
/// compiled, which the checks read and add to, so a role is compiled once.
#[allow(clippy::too_many_arguments)]
pub(in crate::data_contract) fn validate_contract_permissions(
    document_types: &BTreeMap<String, DocumentType>,
    config: &DataContractConfig,
    roles: RoleCompilations,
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
        Some(0) => v0::contract::validate_contract_permissions_v0(
            document_types,
            config,
            roles,
            data_contract_id,
            data_contract_system_version,
            schema_defs,
            definitions,
            platform_version,
        ),
        // Only a mis-built table selects an unknown generation: an internal error
        Some(version) => Err(ProtocolError::UnknownVersionMismatch {
            method: "validate_contract_permissions".to_string(),
            known_versions: vec![0],
            received: version,
        }),
    }
}
