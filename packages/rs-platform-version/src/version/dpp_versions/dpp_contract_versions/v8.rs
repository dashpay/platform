use crate::version::dpp_versions::dpp_contract_versions::v7::CONTRACT_VERSIONS_V7;
use crate::version::dpp_versions::dpp_contract_versions::{
    DPPContractVersions, DocumentTypeClassMethodVersions, DocumentTypeVersions,
};

/// Introduced in protocol version 16. Differs from v7 in:
/// - `try_from_definition`, `Some(0)` rather than `None`: a document type can be built from its
///   typed definition (`DocumentTypeDefinition`) as well as from its schema, to the same
///   document type. No state transition carries a definition yet, so registration still goes
///   through `try_from_schema` 4, unchanged.
/// - `create_document_types_from_definitions`, `Some(0)` rather than `None`: the document types
///   of a contract can be built from their typed definitions, as a contract in serialization
///   format version 3 holds them. No state transition carries that format yet.
///
/// v7 remains unchanged for `PROTOCOL_VERSION_15`.
pub const CONTRACT_VERSIONS_V8: DPPContractVersions = DPPContractVersions {
    document_type_versions: DocumentTypeVersions {
        class_method_versions: DocumentTypeClassMethodVersions {
            try_from_definition: Some(0),
            create_document_types_from_definitions: Some(0),
            ..CONTRACT_VERSIONS_V7
                .document_type_versions
                .class_method_versions
        },
        ..CONTRACT_VERSIONS_V7.document_type_versions
    },
    ..CONTRACT_VERSIONS_V7
};
