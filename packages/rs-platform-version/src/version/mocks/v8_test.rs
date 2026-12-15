use crate::version::dpp_versions::dpp_state_transition_serialization_versions::DPPStateTransitionSerializationVersions;
use crate::version::dpp_versions::DPPVersion;
use crate::version::mocks::v7_test::TEST_PLATFORM_V7;
use crate::version::mocks::TEST_PROTOCOL_VERSION_SHIFT_BYTES;
use crate::version::{FeatureVersionBounds, PlatformVersion};

pub const TEST_PROTOCOL_VERSION_8: u32 = (1 << TEST_PROTOCOL_VERSION_SHIFT_BYTES) + 8;

/// Exercises the split codec with authorization separated from execution.
pub const TEST_PLATFORM_V8: PlatformVersion = PlatformVersion {
    protocol_version: TEST_PROTOCOL_VERSION_8,
    dpp: DPPVersion {
        state_transition_serialization_versions: DPPStateTransitionSerializationVersions {
            split_form: Some(FeatureVersionBounds {
                min_version: 0,
                max_version: 0,
                default_current_version: 0,
            }),
            ..TEST_PLATFORM_V7.dpp.state_transition_serialization_versions
        },
        ..TEST_PLATFORM_V7.dpp
    },
    ..TEST_PLATFORM_V7
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_differ_from_v7_only_in_protocol_version_and_split_form() {
        let mut expected = TEST_PLATFORM_V7;
        expected.protocol_version = TEST_PROTOCOL_VERSION_8;
        let split = &mut expected
            .dpp
            .state_transition_serialization_versions
            .split_form;
        assert!(split.is_none());
        *split = TEST_PLATFORM_V8
            .dpp
            .state_transition_serialization_versions
            .split_form;
        assert!(split.is_some());
        assert_eq!(format!("{TEST_PLATFORM_V8:?}"), format!("{expected:?}"));
    }
}
