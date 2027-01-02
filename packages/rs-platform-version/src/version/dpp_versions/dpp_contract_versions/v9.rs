use crate::version::dpp_versions::dpp_contract_versions::v8::CONTRACT_VERSIONS_V8;
use crate::version::dpp_versions::dpp_contract_versions::{
    DPPContractVersions, DataContractMethodVersions,
};

/// Introduced with protocol version 17. Compared with version 8: `methods.validate_document` is 4
/// rather than 3, which refuses a document with a value it cannot be stored with.
pub const CONTRACT_VERSIONS_V9: DPPContractVersions = DPPContractVersions {
    methods: DataContractMethodVersions {
        validate_document: 4,
        ..CONTRACT_VERSIONS_V8.methods
    },
    ..CONTRACT_VERSIONS_V8
};
