use crate::version::fee::archive::v1::FEE_ARCHIVE_VERSION1;
use crate::version::fee::data_contract_registration::v2::FEE_DATA_CONTRACT_REGISTRATION_VERSION2;
use crate::version::fee::data_contract_validation::v1::FEE_DATA_CONTRACT_VALIDATION_VERSION1;
use crate::version::fee::document_reference::v1::FEE_DOCUMENT_REFERENCE_VERSION1;
use crate::version::fee::document_ttl::v1::FEE_DOCUMENT_TTL_VERSION1;
use crate::version::fee::document_validation::v1::FEE_DOCUMENT_VALIDATION_VERSION1;
use crate::version::fee::hashing::v1::FEE_HASHING_VERSION1;
use crate::version::fee::private_document::v1::FEE_PRIVATE_DOCUMENT_VERSION1;
use crate::version::fee::processing::v1::FEE_PROCESSING_VERSION1;
use crate::version::fee::signature::v1::FEE_SIGNATURE_VERSION1;
use crate::version::fee::smart_contract::v1::FEE_SMART_CONTRACT_VERSION1;
use crate::version::fee::state_transition_min_fees::v1::STATE_TRANSITION_MIN_FEES_VERSION1;
use crate::version::fee::storage::v1::FEE_STORAGE_VERSION1;
use crate::version::fee::time_range_ttl::v1::FEE_TIME_RANGE_TTL_VERSION1;
use crate::version::fee::vote_resolution_fund_fees::v1::VOTE_RESOLUTION_FUND_FEES_VERSION1;
use crate::version::fee::FeeVersion;

/// Introduced in protocol version 9 (2.0)
pub const FEE_VERSION2: FeeVersion = FeeVersion {
    fee_version_number: 1,
    uses_version_fee_multiplier_permille: Some(1000), //No action
    storage: FEE_STORAGE_VERSION1,
    signature: FEE_SIGNATURE_VERSION1,
    hashing: FEE_HASHING_VERSION1,
    processing: FEE_PROCESSING_VERSION1,
    data_contract_validation: FEE_DATA_CONTRACT_VALIDATION_VERSION1,
    data_contract_registration: FEE_DATA_CONTRACT_REGISTRATION_VERSION2, // changed to v2
    state_transition_min_fees: STATE_TRANSITION_MIN_FEES_VERSION1,
    vote_resolution_fund_fees: VOTE_RESOLUTION_FUND_FEES_VERSION1,
    // Unread before protocol version 14: the document `ttl` keyword does not parse there.
    document_ttl: FEE_DOCUMENT_TTL_VERSION1,
    // Unread before protocol version 14: `chooseFirst` does not parse there.
    document_reference: FEE_DOCUMENT_REFERENCE_VERSION1,
    // Unread before protocol version 15: no private document entry is admitted there.
    private_document: FEE_PRIVATE_DOCUMENT_VERSION1,
    archive: FEE_ARCHIVE_VERSION1,
    // Unread before protocol version 17: no contract has code there.
    smart_contract: FEE_SMART_CONTRACT_VERSION1,
    // Unread before protocol version 16: expired windows are removed inside writes there.
    time_range_ttl: FEE_TIME_RANGE_TTL_VERSION1,
    // Unread before protocol version 16: nothing is charged for matching a text there.
    document_validation: FEE_DOCUMENT_VALIDATION_VERSION1,
};
