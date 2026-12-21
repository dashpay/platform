//! Register all wallet test versions together before the first lookup by number.

use dpp::version::fee::v5::FEE_VERSION5;
use dpp::version::{FeatureVersionBounds, PlatformVersion};
use platform_version::version::mocks::{
    v2_test::TEST_PLATFORM_V2, v3_test::TEST_PLATFORM_V3, v4_test::TEST_PLATFORM_V4,
    v6_test::TEST_PLATFORM_V6, v7_test::TEST_PLATFORM_V7, v8_test::TEST_PLATFORM_V8,
    TEST_PROTOCOL_VERSION_SHIFT_BYTES,
};
use platform_version::version::PLATFORM_TEST_VERSIONS;

pub(super) fn split_version() -> &'static PlatformVersion {
    batch_version();
    &TEST_PLATFORM_V8
}

/// A test protocol version: the latest one with room for a few items and the split codec, as
/// the cap and the segregated witness will be once they are raised. The SDK reads its version
/// tables by number, so the version is registered with the test versions, beside the default
/// ones other tests of this binary look up by number.
pub(super) fn batch_version() -> &'static PlatformVersion {
    const BATCH_TEST_PROTOCOL_VERSION: u32 = (1 << TEST_PROTOCOL_VERSION_SHIFT_BYTES) + 0xBA7C;
    let versions = PLATFORM_TEST_VERSIONS.get_or_init(|| {
        let mut version = PlatformVersion::latest().clone();
        version.protocol_version = BATCH_TEST_PROTOCOL_VERSION;
        version.system_limits.max_transitions_in_documents_batch = 6;
        version
            .dpp
            .state_transition_serialization_versions
            .split_form = Some(FeatureVersionBounds {
            min_version: 0,
            max_version: 0,
            default_current_version: 0,
        });
        version.dpp.methods.archive_fee = Some(0);
        version.fee_version = FEE_VERSION5;
        let mut upgraded = version.clone();
        upgraded.protocol_version += 1;
        upgraded
            .dpp
            .state_transition_serialization_versions
            .split_form = None;
        vec![
            TEST_PLATFORM_V2,
            TEST_PLATFORM_V3,
            TEST_PLATFORM_V4,
            TEST_PLATFORM_V6,
            TEST_PLATFORM_V7,
            TEST_PLATFORM_V8,
            version,
            upgraded,
        ]
    });
    versions
        .iter()
        .find(|version| version.protocol_version == BATCH_TEST_PROTOCOL_VERSION)
        .expect("the batch test version is registered before any other test version")
}
