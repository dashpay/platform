use super::v11::DRIVE_ABCI_VALIDATION_VERSIONS_V11;
use super::{
    DriveAbciStateTransitionCommonValidationVersions, DriveAbciStateTransitionValidationVersion,
    DriveAbciStateTransitionValidationVersions, DriveAbciValidationVersions,
};

/// Drive ABCI validation versions 12, introduced in protocol version 16 with the emergency
/// switches. Differs from v11 in:
///
/// - `validate_emergency_switches`, `Some(0)` rather than `None`: a state transition that a
///   paused or switched-off emergency switch gates is refused without a fee, in check tx and
///   in a block.
/// - the masternode vote `transform_into_action`, 2 rather than 1: an evonode's flip of an
///   emergency switch is transformed, and held to the rules of a flip (the voter is an evonode
///   that is not banned, the switch exists and is not off, the flip changes, the change limit
///   is not passed, and a flip is not withdrawn during a pause). A vote of either other kind
///   transforms through version 1, unchanged.
/// - `validate_identity_public_key_contract_bounds`, 3 rather than 2: static key bounds are
///   delegated to DPP, preserving v2's errors and billing.
pub const DRIVE_ABCI_VALIDATION_VERSIONS_V12: DriveAbciValidationVersions =
    DriveAbciValidationVersions {
        state_transitions: DriveAbciStateTransitionValidationVersions {
            common_validation_methods: DriveAbciStateTransitionCommonValidationVersions {
                validate_identity_public_key_contract_bounds: 3,
                ..DRIVE_ABCI_VALIDATION_VERSIONS_V11
                    .state_transitions
                    .common_validation_methods
            },
            masternode_vote_state_transition: DriveAbciStateTransitionValidationVersion {
                transform_into_action: 2,
                ..DRIVE_ABCI_VALIDATION_VERSIONS_V11
                    .state_transitions
                    .masternode_vote_state_transition
            },
            ..DRIVE_ABCI_VALIDATION_VERSIONS_V11.state_transitions
        },
        validate_emergency_switches: Some(0),
        ..DRIVE_ABCI_VALIDATION_VERSIONS_V11
    };
