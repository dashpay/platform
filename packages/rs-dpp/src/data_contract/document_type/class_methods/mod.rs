use crate::consensus::basic::data_contract::DataContractInvalidRequiredFieldsUpdateError;
#[cfg(feature = "validation")]
use crate::consensus::basic::BasicError;
#[cfg(feature = "validation")]
use crate::consensus::ConsensusError;
use crate::data_contract::errors::DataContractError;
use crate::ProtocolError;

pub(crate) mod apply_required_since;
mod compile_role;
// Builds each document type through `try_from_definition`, which writes back the schema a
// definition declares, for the document type to keep
#[cfg(feature = "json-conversion")]
mod create_document_types_from_definitions;
mod create_document_types_from_document_schemas;
mod parse_typed_array;
mod reference_shape;
pub(in crate::data_contract) mod shared_validation;
mod should_use_creator_id;
mod system_properties;
// Writes back the schema a definition declares, for the document type to keep
#[cfg(feature = "json-conversion")]
mod try_from_definition;
mod try_from_schema;
mod validate_permissions;

pub use compile_role::compile_role;
pub(in crate::data_contract) use compile_role::first_rounded_number;
pub(in crate::data_contract) use try_from_schema::role_naming_refusal;
#[cfg(test)]
pub(crate) use try_from_schema::written_back_decoy;
#[cfg(all(test, feature = "validation"))]
pub(in crate::data_contract) use try_from_schema::DOCUMENT_SCHEMA_ROOT_KEYS;
#[cfg(all(test, feature = "validation"))]
pub(in crate::data_contract) use try_from_schema::DOCUMENT_SCHEMA_ROOT_KEYS_WITH_PERMISSIONS;
#[cfg(feature = "validation")]
pub(in crate::data_contract) use try_from_schema::{
    first_index_listing_too_many_properties, first_repeated_key_of_definitions,
    first_repeated_key_of_schema,
};
pub use try_from_schema::{
    referenced_peer_kind_error, referenced_peer_kind_mismatch, referenced_reads_error,
    where_condition_literal_error,
};
pub(in crate::data_contract) use try_from_schema::{
    resolve_derived_index_properties, validate_preallocated_indexes_kept_on_removal,
    validate_summable_off_count_indexes_lossless,
};
#[cfg(feature = "validation")]
pub(in crate::data_contract) use validate_permissions::validate_declared_roles;
pub(in crate::data_contract) use validate_permissions::{
    changes_hands, role_operand_refusal, writer_reference_leaf_membership,
};
pub use validate_permissions::{
    role_source_error, role_where_referenced_side_error, where_referenced_side_unread_error,
    RoleWhereEntry, RoleWhereRefusal,
};

#[inline]
pub(crate) fn consensus_or_protocol_data_contract_error(
    data_contract_error: DataContractError,
) -> ProtocolError {
    #[cfg(feature = "validation")]
    {
        ProtocolError::ConsensusError(
            ConsensusError::BasicError(BasicError::ContractError(data_contract_error)).into(),
        )
    }
    #[cfg(not(feature = "validation"))]
    {
        ProtocolError::DataContractError(data_contract_error)
    }
}

#[inline]
pub(crate) fn consensus_or_protocol_required_fields_error(
    error: DataContractInvalidRequiredFieldsUpdateError,
) -> ProtocolError {
    #[cfg(feature = "validation")]
    {
        ProtocolError::ConsensusError(
            ConsensusError::BasicError(BasicError::DataContractInvalidRequiredFieldsUpdateError(
                error,
            ))
            .into(),
        )
    }
    #[cfg(not(feature = "validation"))]
    {
        ProtocolError::DataContractError(DataContractError::InvalidContractStructure(
            error.to_string(),
        ))
    }
}

#[inline]
pub(crate) fn consensus_or_protocol_value_error(
    platform_value_error: platform_value::Error,
) -> ProtocolError {
    #[cfg(feature = "validation")]
    {
        ProtocolError::ConsensusError(
            ConsensusError::BasicError(BasicError::ValueError(platform_value_error.into())).into(),
        )
    }
    #[cfg(not(feature = "validation"))]
    {
        ProtocolError::ValueError(platform_value_error)
    }
}
