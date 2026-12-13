use crate::version::protocol_version::PlatformVersion;
use crate::version::v16::PLATFORM_V16;
use crate::version::ProtocolVersion;

pub const PROTOCOL_VERSION_17: ProtocolVersion = 17;

/// Introduced as the activation gate for the consensus changes of the 5.3 line.
///
/// Every table this version does not name is protocol version 16's (`..PLATFORM_V16`), so a
/// change made in place to an unreleased protocol version 16 table reaches this version too.
/// Functionally identical to v16 at introduction: no table is named and nothing behaves
/// differently. Each change that needs this gate lands in its own follow-up, adds a numbered
/// note here and names the table it bumps in `PLATFORM_V17` with a `// changed:` comment.
///
/// v17 hosts no consensus changes yet.
pub const PLATFORM_V17: PlatformVersion = PlatformVersion {
    protocol_version: PROTOCOL_VERSION_17,
    ..PLATFORM_V16
};
