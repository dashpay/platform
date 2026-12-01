use crate::version::dpp_versions::dpp_contract_versions::v8::CONTRACT_VERSIONS_V8;
use crate::version::dpp_versions::dpp_validation_versions::v7::DPP_VALIDATION_VERSIONS_V7;
use crate::version::dpp_versions::DPPVersion;
use crate::version::drive_abci_versions::drive_abci_validation_versions::{
    DriveAbciStateTransitionValidationVersions, DriveAbciValidationVersions,
};
use crate::version::drive_abci_versions::DriveAbciVersion;
use crate::version::mocks::TEST_PROTOCOL_VERSION_SHIFT_BYTES;
use crate::version::protocol_version::PlatformVersion;
use crate::version::system_limits::v6::SYSTEM_LIMITS_V6;
use crate::version::v16::PLATFORM_V16;

pub const TEST_PROTOCOL_VERSION_5: u32 = (1 << TEST_PROTOCOL_VERSION_SHIFT_BYTES) + 5;

/// Protocol version 16 with the document permission tables: parser generation 5, the native
/// schema check that admits `permissions`, config V3 with shared roles, the compiled document
/// type form that stores permissions, the permission limits and the update checks that freeze
/// them, and the contract create and update checks of role leaves. No network runs it: it
/// exercises the permission model where no protocol version selects it.
pub const TEST_PLATFORM_V5: PlatformVersion = PlatformVersion {
    protocol_version: TEST_PROTOCOL_VERSION_5,
    dpp: DPPVersion {
        contract_versions: CONTRACT_VERSIONS_V8,
        validation: DPP_VALIDATION_VERSIONS_V7,
        ..PLATFORM_V16.dpp
    },
    drive_abci: DriveAbciVersion {
        validation_and_processing: DriveAbciValidationVersions {
            state_transitions: DriveAbciStateTransitionValidationVersions {
                // Checks the leaves of shared roles on contract create and update; the slot
                // joins protocol version 16's validation table when permissions activate
                data_contract_reference_validation: 1,
                ..PLATFORM_V16
                    .drive_abci
                    .validation_and_processing
                    .state_transitions
            },
            ..PLATFORM_V16.drive_abci.validation_and_processing
        },
        ..PLATFORM_V16.drive_abci
    },
    system_limits: SYSTEM_LIMITS_V6,
    ..PLATFORM_V16
};

#[cfg(test)]
mod tests {
    use super::*;

    /// The permission mock is protocol version 16 with the permission tables over it, so every
    /// emergency-switch slot protocol version 16 sets stays as that version sets it: the tables
    /// the mock replaces (DPP contract and validation versions, Drive ABCI validation versions,
    /// system limits) carry them over, and the ones it inherits are protocol version 16's.
    #[test]
    fn should_keep_the_emergency_switch_slots_of_protocol_version_16() {
        let mock = &TEST_PLATFORM_V5;
        let v16 = &PLATFORM_V16;
        let mock_validation = &mock.drive_abci.validation_and_processing;
        let v16_validation = &v16.drive_abci.validation_and_processing;
        assert!(v16_validation.validate_emergency_switches.is_some());
        assert_eq!(
            mock_validation.validate_emergency_switches,
            v16_validation.validate_emergency_switches
        );
        assert_eq!(
            mock_validation
                .state_transitions
                .masternode_vote_state_transition
                .transform_into_action,
            v16_validation
                .state_transitions
                .masternode_vote_state_transition
                .transform_into_action
        );
        assert_eq!(
            mock.drive_abci.methods.voting.evaluate_emergency_switches,
            v16.drive_abci.methods.voting.evaluate_emergency_switches
        );
        let mock_limits = &mock.system_limits;
        let v16_limits = &v16.system_limits;
        assert_eq!(
            mock_limits.emergency_switch_pause_tiers,
            v16_limits.emergency_switch_pause_tiers
        );
        assert_eq!(
            mock_limits.emergency_switch_off_share_numerator,
            v16_limits.emergency_switch_off_share_numerator
        );
        assert_eq!(
            mock_limits.emergency_switch_off_share_denominator,
            v16_limits.emergency_switch_off_share_denominator
        );
        assert_eq!(
            mock_limits.max_emergency_switch_flip_changes_per_evonode,
            v16_limits.max_emergency_switch_flip_changes_per_evonode
        );
        // The tables the mock takes whole from protocol version 16
        assert_eq!(
            format!("{:?}", mock.dpp.voting_versions),
            format!("{:?}", v16.dpp.voting_versions)
        );
        assert_eq!(
            format!("{:?}", mock.drive_abci.methods),
            format!("{:?}", v16.drive_abci.methods)
        );
        assert_eq!(format!("{:?}", mock.drive), format!("{:?}", v16.drive));
        // The permission check of role leaves is the only change to the validation table
        let mut expected = v16_validation.clone();
        expected
            .state_transitions
            .data_contract_reference_validation = 1;
        assert_eq!(format!("{mock_validation:?}"), format!("{expected:?}"));
    }
}
