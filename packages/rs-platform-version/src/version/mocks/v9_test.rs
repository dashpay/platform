use crate::version::dpp_versions::dpp_method_versions::DPPMethodVersions;
use crate::version::dpp_versions::DPPVersion;
use crate::version::fee::v5::FEE_VERSION5;
use crate::version::mocks::TEST_PROTOCOL_VERSION_SHIFT_BYTES;
use crate::version::v16::PLATFORM_V16;
use crate::version::PlatformVersion;

pub const TEST_PROTOCOL_VERSION_9: u32 = (1 << TEST_PROTOCOL_VERSION_SHIFT_BYTES) + 9;

/// Exercises archive fees with the execution and serialization rules of `PLATFORM_V16`.
pub const TEST_PLATFORM_V9: PlatformVersion = PlatformVersion {
    protocol_version: TEST_PROTOCOL_VERSION_9,
    fee_version: FEE_VERSION5,
    dpp: DPPVersion {
        methods: DPPMethodVersions {
            archive_fee: Some(0),
            ..PLATFORM_V16.dpp.methods
        },
        ..PLATFORM_V16.dpp
    },
    ..PLATFORM_V16
};
