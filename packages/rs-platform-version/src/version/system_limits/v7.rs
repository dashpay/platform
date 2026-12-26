use crate::version::system_limits::smart_contracts::v1::SMART_CONTRACT_LIMITS_V1;
use crate::version::system_limits::v6::SYSTEM_LIMITS_V6;
use crate::version::system_limits::SystemLimits;

/// System limits for protocol version 17. Relative to `SYSTEM_LIMITS_V6`, which protocol
/// version 16 runs on, contracts may have code (`smart_contracts`, `None` before).
pub const SYSTEM_LIMITS_V7: SystemLimits = SystemLimits {
    smart_contracts: Some(SMART_CONTRACT_LIMITS_V1),
    ..SYSTEM_LIMITS_V6
};
