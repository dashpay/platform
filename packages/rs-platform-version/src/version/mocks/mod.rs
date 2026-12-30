use super::v16::PLATFORM_V16;
use super::v17::PLATFORM_V17;
use super::PlatformVersion;

pub mod v10_test;
pub mod v11_test;
pub mod v12_test;
pub mod v13_test;
pub mod v2_test;
pub mod v3_test;
pub mod v4_test;
pub mod v6_test;
pub mod v7_test;
pub mod v8_test;
pub mod v9_test;

pub const TEST_PROTOCOL_VERSION_SHIFT_BYTES: u32 = 28;

// Keep the marketplace and authorization fixtures independent of batch activation.
// In particular, the legacy block loop in mocks 7 and 9 cannot run atomic batches.
const SINGLE_ITEM_PLATFORM_V16: PlatformVersion = single_item(PLATFORM_V16);
const SINGLE_ITEM_PLATFORM_V17: PlatformVersion = single_item(PLATFORM_V17);

const fn single_item(mut version: PlatformVersion) -> PlatformVersion {
    version.system_limits.max_transitions_in_documents_batch = 1;
    version
        .drive_abci
        .methods
        .state_transition_processing
        .process_batch = None;
    version
}
