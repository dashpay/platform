use crate::version::system_limits::v5::SYSTEM_LIMITS_V5;
use crate::version::system_limits::SystemLimits;

/// System limits for protocol version 17. Relative to `SYSTEM_LIMITS_V5`, which protocol
/// versions 15 and 16 run on:
///
/// * Frozen listings: a `TokenDestroyFrozenFunds` destroys at most 16 open listings of the
///   frozen identity with its balance (`max_frozen_listings_destroyed_per_transition`, `None`
///   before).
pub const SYSTEM_LIMITS_V6: SystemLimits = SystemLimits {
    max_frozen_listings_destroyed_per_transition: Some(16), // changed: a frozen identity's destroy takes at most 16 listings
    ..SYSTEM_LIMITS_V5
};
