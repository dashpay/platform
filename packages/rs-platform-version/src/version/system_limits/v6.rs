use crate::version::system_limits::v5::SYSTEM_LIMITS_V5;
use crate::version::system_limits::SystemLimits;

/// System limits for protocol version 16. Relative to `SYSTEM_LIMITS_V5`, which protocol
/// version 15 runs on:
///
/// * State transition size: a serialized state transition takes at most 81,920 bytes
///   (`max_state_transition_size`, 20,480 before), four times what it took. A post-quantum
///   signature is large: an ML_DSA_65 signature with its public key is 5,261 bytes and an
///   SLH_DSA_SHA2_128S signature with its key is 7,888, so 20,480 bytes held three of the first
///   and two of the second. Nothing else is raised. What the old size alone held back is now
///   held by its own limit where it has one: a shielded transition by
///   `max_shielded_transition_actions` (16, where 6 fit), the keys an identity transition adds
///   by `max_public_keys_in_creation` (6), a contract by `max_serialized_size` (65,000 bytes).
pub const SYSTEM_LIMITS_V6: SystemLimits = SystemLimits {
    max_state_transition_size: 81_920, // changed: 80 KiB, four times the 20 KiB of every earlier version
    ..SYSTEM_LIMITS_V5
};
