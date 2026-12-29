use super::archive::v2::FEE_ARCHIVE_VERSION2;
use super::v4::FEE_VERSION4;
use super::FeeVersion;

/// Archive and rewind fees leave storage rates and the stored fee version number unchanged.
pub const FEE_VERSION5: FeeVersion = FeeVersion {
    archive: FEE_ARCHIVE_VERSION2,
    // Charge for undoing the applied prefix and raise the cost of exhausting
    // the block's paid rewind allowance.
    batch_rewind_fee: 19_000_000,
    ..FEE_VERSION4
};
