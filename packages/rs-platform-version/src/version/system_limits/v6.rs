use crate::version::system_limits::v5::SYSTEM_LIMITS_V5;
use crate::version::system_limits::SystemLimits;

/// System limits for protocol version 16. Relative to `SYSTEM_LIMITS_V5`, which protocol
/// version 15 runs on:
///
/// * Post-quantum platform addresses: a `P2pqsh` address is the hash of a set of at most 16
///   keys (`max_p2pqsh_keys`, `None` before). A witness that spends from one lists every key
///   of its set, and one listing more is refused as a witness that does not verify.
pub const SYSTEM_LIMITS_V6: SystemLimits = SystemLimits {
    max_p2pqsh_keys: Some(16), // changed: a P2pqsh address is the hash of at most 16 keys
    ..SYSTEM_LIMITS_V5
};
