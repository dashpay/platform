use crate::version::drive_versions::drive_state_transition_method_versions::v6::DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V6;
use crate::version::drive_versions::drive_state_transition_method_versions::{
    DriveStateTransitionActionConvertToHighLevelOperationsMethodVersions,
    DriveStateTransitionMethodVersions,
};

/// Introduced in protocol v17: `document_purchase_transition` 2 pays the price of a document that
/// belongs to its contract into the main bucket of the contract, where generation 1 asks for the
/// balance of an identity. Every other selector matches v6.
pub const DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V7: DriveStateTransitionMethodVersions =
    DriveStateTransitionMethodVersions {
        convert_to_high_level_operations:
            DriveStateTransitionActionConvertToHighLevelOperationsMethodVersions {
                document_purchase_transition: 2, // changed: the seller may be the contract
                ..DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V6.convert_to_high_level_operations
            },
        ..DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V6
    };
