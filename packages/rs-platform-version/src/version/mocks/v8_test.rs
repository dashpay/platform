use crate::version::dpp_versions::dpp_state_transition_serialization_versions::DPPStateTransitionSerializationVersions;
use crate::version::dpp_versions::DPPVersion;
use crate::version::drive_abci_versions::drive_abci_validation_versions::DriveAbciValidationVersions;
use crate::version::drive_abci_versions::DriveAbciVersion;
use crate::version::mocks::v7_test::TEST_PLATFORM_V7;
use crate::version::mocks::TEST_PROTOCOL_VERSION_SHIFT_BYTES;
use crate::version::v16::PLATFORM_V16;
use crate::version::{FeatureVersionBounds, PlatformVersion};

pub const TEST_PROTOCOL_VERSION_8: u32 = (1 << TEST_PROTOCOL_VERSION_SHIFT_BYTES) + 8;

/// Exercises the split codec with authorization separated from execution.
pub const TEST_PLATFORM_V8: PlatformVersion = PlatformVersion {
    protocol_version: TEST_PROTOCOL_VERSION_8,
    // Standalone split execution calls the shielded verifier directly. Keep the legacy
    // processor and its batch validators together until split execution supports batches.
    drive_abci: DriveAbciVersion {
        validation_and_processing: DriveAbciValidationVersions {
            validate_shielded_proof: TEST_PLATFORM_V7
                .drive_abci
                .validation_and_processing
                .validate_shielded_proof,
            ..PLATFORM_V16.drive_abci.validation_and_processing
        },
        ..PLATFORM_V16.drive_abci
    },
    dpp: DPPVersion {
        state_transition_serialization_versions: DPPStateTransitionSerializationVersions {
            split_form: Some(FeatureVersionBounds {
                min_version: 0,
                max_version: 0,
                default_current_version: 0,
            }),
            ..PLATFORM_V16.dpp.state_transition_serialization_versions
        },
        ..PLATFORM_V16.dpp
    },
    ..PLATFORM_V16
};
