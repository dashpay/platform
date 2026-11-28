use crate::version::dpp_versions::dpp_validation_versions::{
    DPPValidationVersions, DataContractValidationVersions, DocumentTypeValidationVersions,
};

use super::v6::DPP_VALIDATION_VERSIONS_V6;

/// Document permissions validation versions.
///
/// Document type `validate_update` 3 refuses an update that changes a type's parsed
/// permission rules, and config `validate_config_update` 3 one that changes the contract's
/// shared roles or sends a config version below the stored one.
pub const DPP_VALIDATION_VERSIONS_V7: DPPValidationVersions = DPPValidationVersions {
    document_type: DocumentTypeValidationVersions {
        validate_update: 3, // changed: permission rules are frozen
        ..DPP_VALIDATION_VERSIONS_V6.document_type
    },
    data_contract: DataContractValidationVersions {
        validate_config_update: 3, // changed: roles are frozen, and the config is never lowered
        ..DPP_VALIDATION_VERSIONS_V6.data_contract
    },
    ..DPP_VALIDATION_VERSIONS_V6
};
