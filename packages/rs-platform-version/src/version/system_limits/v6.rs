use crate::version::system_limits::v5::SYSTEM_LIMITS_V5;
use crate::version::system_limits::SystemLimits;

/// System limits of document permissions. Relative to `SYSTEM_LIMITS_V5`:
///
/// * A document type declares at most 16 permission rules
///   (`max_permission_rules_per_document_type`, `None` before).
/// * A contract declares at most 16 shared roles (`max_contract_roles`, `None` before).
/// * A role is closed through a chain of at most 4 roles (`max_role_delegation_depth`,
///   `None` before), the limit on reference expression nesting.
/// * Classifying a contract's roles takes at most 2,000,000 steps
///   (`max_role_classification_steps`, `None` before).
///
/// No protocol version selects it: only the mock version exercising document permissions
/// (`TEST_PLATFORM_V5`) does.
#[cfg_attr(not(feature = "mock-versions"), allow(dead_code))]
pub const SYSTEM_LIMITS_V6: SystemLimits = SystemLimits {
    max_permission_rules_per_document_type: Some(16), // changed: permission rules per document type
    max_contract_roles: Some(16),                     // changed: shared roles per contract
    max_role_delegation_depth: Some(4),               // changed: chain a role is closed through
    max_role_classification_steps: Some(2_000_000),   // changed: steps the role classifier may take
    ..SYSTEM_LIMITS_V5
};
