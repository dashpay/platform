use crate::version::dpp_versions::dpp_method_versions::DPPMethodVersions;
use crate::version::dpp_versions::DPPVersion;
use crate::version::fee::v5::FEE_VERSION5;
use crate::version::mocks::v7_test::TEST_PLATFORM_V7;
use crate::version::mocks::TEST_PROTOCOL_VERSION_SHIFT_BYTES;
use crate::version::PlatformVersion;

pub const TEST_PROTOCOL_VERSION_10: u32 = (1 << TEST_PROTOCOL_VERSION_SHIFT_BYTES) + 10;

/// Exercises archive fees with the execution and serialization rules of `TEST_PLATFORM_V7`.
pub const TEST_PLATFORM_V10: PlatformVersion = PlatformVersion {
    protocol_version: TEST_PROTOCOL_VERSION_10,
    fee_version: FEE_VERSION5,
    dpp: DPPVersion {
        methods: DPPMethodVersions {
            archive_fee: Some(0),
            ..TEST_PLATFORM_V7.dpp.methods
        },
        ..TEST_PLATFORM_V7.dpp
    },
    ..TEST_PLATFORM_V7
};
