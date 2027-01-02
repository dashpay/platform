use super::smart_contract::v1::FEE_SMART_CONTRACT_VERSION1;
use super::v5::FEE_VERSION5;
use super::FeeVersion;

/// Introduced in protocol version 17. Storage rates are unchanged, so the stored fee version
/// number stays the same.
pub const FEE_VERSION6: FeeVersion = FeeVersion {
    // Smart contracts (new in protocol version 17). The earlier schedules carry the same group,
    // unread before 17, so the table is spelled out here where it takes effect.
    smart_contract: FEE_SMART_CONTRACT_VERSION1,
    ..FEE_VERSION5
};
