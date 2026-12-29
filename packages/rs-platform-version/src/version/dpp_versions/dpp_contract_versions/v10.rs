use crate::version::dpp_versions::dpp_contract_versions::v9::CONTRACT_VERSIONS_V9;
use crate::version::dpp_versions::dpp_contract_versions::{
    DPPContractVersions, DataContractMethodVersions,
};

/// Introduced in protocol version 18. Differs from v9 in:
/// - `methods.validate_gained_requirements`, `Some(2)` rather than `Some(1)`: registration and update
///   refuse a new document type with a `ttl` one document of which weighs more than
///   `max_document_expiration_weight_per_document` (`SYSTEM_LIMITS_V8`) when a block deletes it.
pub const CONTRACT_VERSIONS_V10: DPPContractVersions = DPPContractVersions {
    methods: DataContractMethodVersions {
        validate_gained_requirements: Some(2), // changed: the weight of documents that expire
        ..CONTRACT_VERSIONS_V9.methods
    },
    ..CONTRACT_VERSIONS_V9
};
