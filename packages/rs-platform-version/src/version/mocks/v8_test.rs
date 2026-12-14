use crate::version::dpp_versions::dpp_state_transition_serialization_versions::DPPStateTransitionSerializationVersions;
use crate::version::dpp_versions::DPPVersion;
use crate::version::mocks::TEST_PROTOCOL_VERSION_SHIFT_BYTES;
use crate::version::v16::PLATFORM_V16;
use crate::version::{FeatureVersionBounds, PlatformVersion};

pub const TEST_PROTOCOL_VERSION_8: u32 = (1 << TEST_PROTOCOL_VERSION_SHIFT_BYTES) + 8;

/// Exercises the split codec while network protocols still accept only the legacy form.
pub const TEST_PLATFORM_V8: PlatformVersion = PlatformVersion {
    protocol_version: TEST_PROTOCOL_VERSION_8,
    dpp: DPPVersion {
        state_transition_serialization_versions: DPPStateTransitionSerializationVersions {
            split_form: Some(FeatureVersionBounds {
                min_version: 0,
                max_version: 0,
                default_current_version: 0,
            }),
            ..PLATFORM_V16.dpp.state_transition_serialization_versions
        },
        ..PLATFORM_V16.dpp
    },
    ..PLATFORM_V16
};
