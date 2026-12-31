use super::archive::v2::FEE_ARCHIVE_VERSION2;
use super::state_transition_min_fees::v2::STATE_TRANSITION_MIN_FEES_VERSION2;
use super::v4::FEE_VERSION4;
use super::FeeVersion;

/// Introduced in protocol version 16 (5.2). Archive fees and the minimum an identity credit
/// withdrawal must cover do not change storage rates, so the stored fee version number stays the same.
pub const FEE_VERSION5: FeeVersion = FeeVersion {
    archive: FEE_ARCHIVE_VERSION2,
    state_transition_min_fees: STATE_TRANSITION_MIN_FEES_VERSION2,
    ..FEE_VERSION4
};
