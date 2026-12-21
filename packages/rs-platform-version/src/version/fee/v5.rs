use super::archive::v2::FEE_ARCHIVE_VERSION2;
use super::v4::FEE_VERSION4;
use super::FeeVersion;

/// Archive fees do not change storage rates, so the stored fee version number stays the same.
pub const FEE_VERSION5: FeeVersion = FeeVersion {
    archive: FEE_ARCHIVE_VERSION2,
    // A paid rewind has no flat surcharge. Witness bytes are priced only by the archive schedule.
    batch_rewind_fee: 0,
    ..FEE_VERSION4
};
