use crate::version::drive_versions::drive_state_transition_method_versions::v5::DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V5;
use crate::version::drive_versions::drive_state_transition_method_versions::{
    DriveStateTransitionActionConvertToHighLevelOperationsMethodVersions,
    DriveStateTransitionMethodVersions,
};

/// Introduced in protocol v16: `token_destroy_frozen_funds_transition` 1 destroys what a frozen
/// identity's open listings hold with its balance, deleting their `ask` documents. Every other
/// selector matches v5.
pub const DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V6: DriveStateTransitionMethodVersions =
    DriveStateTransitionMethodVersions {
        convert_to_high_level_operations:
            DriveStateTransitionActionConvertToHighLevelOperationsMethodVersions {
                token_destroy_frozen_funds_transition: 1, // changed: also destroys the frozen identity's escrowed listings
                ..DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V5.convert_to_high_level_operations
            },
        ..DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V5
    };
