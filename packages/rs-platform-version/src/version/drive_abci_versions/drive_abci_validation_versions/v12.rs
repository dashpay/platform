use super::v11::DRIVE_ABCI_VALIDATION_VERSIONS_V11;
use super::{
    DriveAbciStateTransitionCommonValidationVersions, DriveAbciStateTransitionValidationVersions,
    DriveAbciValidationVersions,
};

/// Protocol v16 delegates static key bounds to DPP, preserving v2's errors and billing.
pub const DRIVE_ABCI_VALIDATION_VERSIONS_V12: DriveAbciValidationVersions =
    DriveAbciValidationVersions {
        state_transitions: DriveAbciStateTransitionValidationVersions {
            common_validation_methods: DriveAbciStateTransitionCommonValidationVersions {
                validate_identity_public_key_contract_bounds: 3,
                ..DRIVE_ABCI_VALIDATION_VERSIONS_V11
                    .state_transitions
                    .common_validation_methods
            },
            ..DRIVE_ABCI_VALIDATION_VERSIONS_V11.state_transitions
        },
        ..DRIVE_ABCI_VALIDATION_VERSIONS_V11
    };
