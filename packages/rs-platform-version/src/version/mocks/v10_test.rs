use crate::version::fee::storage::FeeStorageVersion;
use crate::version::fee::FeeVersion;
use crate::version::mocks::TEST_PROTOCOL_VERSION_SHIFT_BYTES;
use crate::version::protocol_version::PlatformVersion;
use crate::version::v18::PLATFORM_V18;

pub const TEST_PROTOCOL_VERSION_10: u32 = (1 << TEST_PROTOCOL_VERSION_SHIFT_BYTES) + 10;

/// Protocol version 18 with twice its storage rate, so that a chain can change its fee schedule
/// where the epoch follows an earlier block. No network runs it.
pub const TEST_PLATFORM_V10: PlatformVersion = PlatformVersion {
    protocol_version: TEST_PROTOCOL_VERSION_10,
    fee_version: FeeVersion {
        storage: FeeStorageVersion {
            storage_disk_usage_credit_per_byte: 2 * PLATFORM_V18
                .fee_version
                .storage
                .storage_disk_usage_credit_per_byte,
            ..PLATFORM_V18.fee_version.storage
        },
        ..PLATFORM_V18.fee_version
    },
    ..PLATFORM_V18
};
