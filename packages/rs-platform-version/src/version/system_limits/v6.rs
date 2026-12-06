use crate::version::system_limits::v5::SYSTEM_LIMITS_V5;
use crate::version::system_limits::SystemLimits;

/// System limits for protocol version 16. Relative to `SYSTEM_LIMITS_V5`, which protocol
/// version 15 runs on:
///
/// * State transition size: a serialized state transition takes at most 65,535 bytes
///   (`max_state_transition_size`, 20,480 before), the largest length a 16-bit number holds,
///   so any length a transition bounds still fits the 16-bit counts and sizes the code keeps.
///   A post-quantum signature is large: an ML_DSA_65 signature with its public key is 5,261
///   bytes and an SLH_DSA_SHA2_128S signature with its key is 7,888, so 20,480 bytes held three
///   of the first and two of the second. Nothing else is raised. What the old size alone held back is now
///   held by its own limit where it has one: a shielded transition by
///   `max_shielded_transition_actions` (16, where 6 fit), the keys an identity transition adds
///   by `max_public_keys_in_creation` (6), a contract by `max_serialized_size` (65,000 bytes).
/// * Post-quantum platform addresses: a `P2pqsh` address is the hash of a set of at most 16
///   keys (`max_p2pqsh_keys`, `None` before). A witness that spends from one lists every key
///   of its set, and one listing more is refused as a witness that does not verify.
pub const SYSTEM_LIMITS_V6: SystemLimits = SystemLimits {
    max_state_transition_size: 65_535, // changed: the largest length a 16-bit number holds, where every earlier version takes 20,480
    max_p2pqsh_keys: Some(16),         // changed: a P2pqsh address is the hash of at most 16 keys
    ..SYSTEM_LIMITS_V5
};
