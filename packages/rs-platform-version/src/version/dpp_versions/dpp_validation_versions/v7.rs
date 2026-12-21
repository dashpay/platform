use crate::version::dpp_versions::dpp_validation_versions::{
    DPPValidationVersions, DocumentTypeValidationVersions,
};

use super::v6::DPP_VALIDATION_VERSIONS_V6;

/// Protocol v16 validation versions.
///
/// v3 document-type update validation holds two document types built from their typed
/// definitions to the rules of v2 read from those definitions, with no JSON schema written.
/// A type still held as its schema, one of a contract stored before protocol version 16, is
/// judged by v2 as it was.
pub const DPP_VALIDATION_VERSIONS_V7: DPPValidationVersions = DPPValidationVersions {
    document_type: DocumentTypeValidationVersions {
        validate_update: 3,
        ..DPP_VALIDATION_VERSIONS_V6.document_type
    },
    ..DPP_VALIDATION_VERSIONS_V6
};
