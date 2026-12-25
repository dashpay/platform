use crate::version::protocol_version::PlatformVersion;
use crate::version::v17::PLATFORM_V17;
use crate::version::ProtocolVersion;

pub const PROTOCOL_VERSION_18: ProtocolVersion = 18;

/// Introduced as the activation gate for blocks that are ordered ahead of their execution.
///
/// Every table this version does not name is protocol version 17's (`..PLATFORM_V17`), so a
/// change made in place to an unreleased protocol version 17 table reaches this version too.
///
/// v18 hosts no consensus changes yet.
pub const PLATFORM_V18: PlatformVersion = PlatformVersion {
    protocol_version: PROTOCOL_VERSION_18,
    ..PLATFORM_V17
};
