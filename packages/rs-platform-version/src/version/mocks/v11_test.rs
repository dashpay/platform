use crate::version::consensus_versions::{ConsensusOrderingParams, ConsensusVersions};
use crate::version::mocks::TEST_PROTOCOL_VERSION_SHIFT_BYTES;
use crate::version::protocol_version::PlatformVersion;
use crate::version::v18::PLATFORM_V18;

pub const TEST_PROTOCOL_VERSION_11: u32 = (1 << TEST_PROTOCOL_VERSION_SHIFT_BYTES) + 11;

/// Protocol version 18 without orders ahead of the blocks, so that a chain can go back to running
/// each block before it is voted for. No network runs it.
pub const TEST_PLATFORM_V11: PlatformVersion = PlatformVersion {
    protocol_version: TEST_PROTOCOL_VERSION_11,
    consensus: ConsensusVersions {
        ordering: match PLATFORM_V18.consensus.ordering {
            Some(ordering) => Some(ConsensusOrderingParams {
                is_ahead: false,
                ..ordering
            }),
            None => None,
        },
        ..PLATFORM_V18.consensus
    },
    ..PLATFORM_V18
};
