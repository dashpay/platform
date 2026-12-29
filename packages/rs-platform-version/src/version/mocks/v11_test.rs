use super::{PlatformVersion, PLATFORM_V16, TEST_PROTOCOL_VERSION_SHIFT_BYTES};
use crate::version::system_data_contract_versions::v6::SYSTEM_DATA_CONTRACT_VERSIONS_V6;

pub const TEST_PROTOCOL_VERSION_11: u32 = (1 << TEST_PROTOCOL_VERSION_SHIFT_BYTES) + 11;

/// ABCI handlers resolve the active version by protocol number.
/// Give the enabled batch rules their own number so PV16 stays capped.
pub const TEST_PLATFORM_V11: PlatformVersion = {
    let mut version = PLATFORM_V16;
    version.protocol_version = TEST_PROTOCOL_VERSION_11;
    // The mock number crosses the token market genesis gate, as in mock 8.
    version.system_data_contracts = SYSTEM_DATA_CONTRACT_VERSIONS_V6;
    version.system_limits.max_transitions_in_documents_batch = 10;
    version
        .drive_abci
        .methods
        .state_transition_processing
        .process_batch = Some(0);
    version
};
