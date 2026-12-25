use crate::version::dpp_versions::dpp_validation_versions::{
    DPPValidationVersions, DataContractValidationVersions, DocumentTypeValidationVersions,
};

use super::v6::DPP_VALIDATION_VERSIONS_V6;

/// Protocol v16 validation versions.
///
/// v3 document-type update validation holds two document types built from their typed
/// definitions to the rules of v2 read from those definitions, with no JSON schema written.
/// A type still held as its schema, one of a contract stored before protocol version 16, is
/// judged by v2 as it was.
///
/// v4 document-type update validation checks new requirements against moderator field
/// changes and immutable properties on every type after v3. A type's parsed permissions
/// and the shared roles they name are frozen and must cover new requirements.
/// v3 config update validation freezes the
/// shared roles of config V3, and refuses an update sending a config of a lower version than
/// the stored one.
pub const DPP_VALIDATION_VERSIONS_V7: DPPValidationVersions = DPPValidationVersions {
    document_type: DocumentTypeValidationVersions {
        validate_update: 4, // v3, then stored document and permission checks
        ..DPP_VALIDATION_VERSIONS_V6.document_type
    },
    data_contract: DataContractValidationVersions {
        validate_config_update: 3, // the shared roles are frozen, and no config version is lowered
        ..DPP_VALIDATION_VERSIONS_V6.data_contract
    },
    ..DPP_VALIDATION_VERSIONS_V6
};
