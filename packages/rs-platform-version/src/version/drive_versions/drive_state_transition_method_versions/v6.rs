use crate::version::drive_versions::drive_state_transition_method_versions::v5::DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V5;
use crate::version::drive_versions::drive_state_transition_method_versions::{
    DriveStateTransitionActionConvertToHighLevelOperationsMethodVersions,
    DriveStateTransitionMethodVersions,
};

/// Introduced in protocol v16: `document_replace_transition` 1 and
/// `document_update_price_transition` 2 write a replace and a price update in the name of the
/// stored document's owner, which document permissions let another identity write: the owner
/// keeps the document and keys its `$ownerId` index paths, its storage flags name whoever holds
/// its storage, and the signer's nonce is bumped. A write by the owner is written as before.
/// Every other selector matches v5.
pub const DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V6: DriveStateTransitionMethodVersions =
    DriveStateTransitionMethodVersions {
        convert_to_high_level_operations:
            DriveStateTransitionActionConvertToHighLevelOperationsMethodVersions {
                document_replace_transition: 1, // changed: written in the stored owner's name
                document_update_price_transition: 2, // changed: written in the owner's name
                ..DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V5.convert_to_high_level_operations
            },
        ..DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V5
    };
