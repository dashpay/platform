use crate::version::dpp_versions::dpp_contract_versions::v8::CONTRACT_VERSIONS_V8;
use crate::version::dpp_versions::dpp_contract_versions::{
    DPPContractVersions, DocumentTypeSchemaVersions, DocumentTypeVersions,
};

/// Introduced in protocol version 17. Differs from v8 in:
/// - `random_generated_from`, `Some(0)` rather than `None`: registration admits
///   `sys.random.uniform`, from a typed definition and from a schema alike, since block
///   execution draws its values from the random beacon Tenderdash delivers from consensus
///   version 3 on (v17 notes 1 and 3).
pub const CONTRACT_VERSIONS_V9: DPPContractVersions = DPPContractVersions {
    document_type_versions: DocumentTypeVersions {
        schema: DocumentTypeSchemaVersions {
            random_generated_from: Some(0), // changed: sys.random.uniform is admitted
            ..CONTRACT_VERSIONS_V8.document_type_versions.schema
        },
        ..CONTRACT_VERSIONS_V8.document_type_versions
    },
    ..CONTRACT_VERSIONS_V8
};
