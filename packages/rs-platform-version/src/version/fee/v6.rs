use crate::version::fee::random_draw::v1::FEE_RANDOM_DRAW_VERSION1;
use crate::version::fee::v5::FEE_VERSION5;
use crate::version::fee::FeeVersion;

/// Introduced in protocol version 17 (5.3).
pub const FEE_VERSION6: FeeVersion = FeeVersion {
    // A create of a document whose type draws a value at random (new in protocol version 17)
    // pays for the draw and for the seed. Storage rates are unchanged, so the
    // fee_version_number inherited from FEE_VERSION5 stays. The earlier schedules carry the same
    // group, unread before 17, so the table is spelled out here where it takes effect.
    random_draw: FEE_RANDOM_DRAW_VERSION1,
    ..FEE_VERSION5
};
