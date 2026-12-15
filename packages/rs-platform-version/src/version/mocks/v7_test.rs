use crate::version::drive_abci_versions::drive_abci_validation_versions::{
    DriveAbciStateTransitionCommonValidationVersions, DriveAbciStateTransitionValidationVersion,
    DriveAbciStateTransitionValidationVersions, DriveAbciValidationVersions,
};
use crate::version::drive_abci_versions::DriveAbciVersion;
use crate::version::mocks::TEST_PROTOCOL_VERSION_SHIFT_BYTES;
use crate::version::protocol_version::PlatformVersion;
use crate::version::v16::PLATFORM_V16;

pub const TEST_PROTOCOL_VERSION_7: u32 = (1 << TEST_PROTOCOL_VERSION_SHIFT_BYTES) + 7;

/// Protocol version 16 with authorization separated from execution. No network runs this
/// version: it runs the generations that split them where no protocol version selects them, so
/// a test can hold them to the results of the generations they replace. The slots:
/// - `process_state_transition` 1: execution reads the state transition without the signature
///   of an identity-signed transition, without the signature made with the key of an asset
///   lock, without the witnesses of its address inputs, without the proofs of possession of
///   the keys it adds and without the witness of the shielded bundles it carries of its own,
///   and asks the authorization step to verify each;
/// - `validate_state_transition_identity_signed` 3: generation 2's fetch, key checks and
///   charges, with the signature verified by the authorization step;
/// - `transform_into_action` 1 of identity create, identity top up and address funding from
///   asset lock: generation 0, with the asset lock signature verified by the authorization step;
/// - `validate_address_witnesses` 2: generation 1's limit, stored key read and witness count,
///   with the witnesses verified by the authorization step and their verification charged from
///   the declaration of each input;
/// - `advanced_structure` 3 of identity create, and 2 of identity update and identity create
///   from addresses: the previous generation, with the proofs of possession of the added keys
///   verified by the authorization step and their verification charged by key type;
/// - `validate_shielded_proof` 3: generation 2's key checks, with the shielded bundles a
///   transition carries of its own, and the proofs of possession of the keys an identity create
///   from the shielded pool adds, verified by the authorization step;
/// - `transform_into_action` 2 of shield from asset lock and 1 of shield from identity: the
///   previous generation, with the asset lock signature of the former and the shielded bundle
///   of both verified by the authorization step, a bundle that does not verify still paid for.
pub const TEST_PLATFORM_V7: PlatformVersion = PlatformVersion {
    protocol_version: TEST_PROTOCOL_VERSION_7,
    drive_abci: DriveAbciVersion {
        validation_and_processing: DriveAbciValidationVersions {
            process_state_transition: 1,
            validate_address_witnesses: 2,
            validate_shielded_proof: 3,
            state_transitions: DriveAbciStateTransitionValidationVersions {
                common_validation_methods: DriveAbciStateTransitionCommonValidationVersions {
                    validate_state_transition_identity_signed: 3,
                    ..PLATFORM_V16
                        .drive_abci
                        .validation_and_processing
                        .state_transitions
                        .common_validation_methods
                },
                identity_create_state_transition: DriveAbciStateTransitionValidationVersion {
                    advanced_structure: Some(3),
                    transform_into_action: 1,
                    ..PLATFORM_V16
                        .drive_abci
                        .validation_and_processing
                        .state_transitions
                        .identity_create_state_transition
                },
                identity_top_up_state_transition: DriveAbciStateTransitionValidationVersion {
                    transform_into_action: 1,
                    ..PLATFORM_V16
                        .drive_abci
                        .validation_and_processing
                        .state_transitions
                        .identity_top_up_state_transition
                },
                address_funds_from_asset_lock: DriveAbciStateTransitionValidationVersion {
                    transform_into_action: 1,
                    ..PLATFORM_V16
                        .drive_abci
                        .validation_and_processing
                        .state_transitions
                        .address_funds_from_asset_lock
                },
                identity_update_state_transition: DriveAbciStateTransitionValidationVersion {
                    advanced_structure: Some(2),
                    ..PLATFORM_V16
                        .drive_abci
                        .validation_and_processing
                        .state_transitions
                        .identity_update_state_transition
                },
                identity_create_from_addresses_state_transition:
                    DriveAbciStateTransitionValidationVersion {
                        advanced_structure: Some(2),
                        ..PLATFORM_V16
                            .drive_abci
                            .validation_and_processing
                            .state_transitions
                            .identity_create_from_addresses_state_transition
                    },
                shield_from_asset_lock_state_transition:
                    DriveAbciStateTransitionValidationVersion {
                        transform_into_action: 2,
                        ..PLATFORM_V16
                            .drive_abci
                            .validation_and_processing
                            .state_transitions
                            .shield_from_asset_lock_state_transition
                    },
                shield_from_identity_state_transition: DriveAbciStateTransitionValidationVersion {
                    transform_into_action: 1,
                    ..PLATFORM_V16
                        .drive_abci
                        .validation_and_processing
                        .state_transitions
                        .shield_from_identity_state_transition
                },
                ..PLATFORM_V16
                    .drive_abci
                    .validation_and_processing
                    .state_transitions
            },
            ..PLATFORM_V16.drive_abci.validation_and_processing
        },
        ..PLATFORM_V16.drive_abci
    },
    ..PLATFORM_V16
};

#[cfg(test)]
mod tests {
    use super::*;

    /// The mock differs from protocol version 16 in its number and in the twelve generations
    /// that separate authorization from execution, and nowhere else, so a run under it compares
    /// exactly those generations with the ones protocol version 16 selects.
    #[test]
    fn should_differ_from_protocol_version_16_only_in_the_authorization_split() {
        let mock = &TEST_PLATFORM_V7;
        let v16 = &PLATFORM_V16;
        let v16_validation = &v16.drive_abci.validation_and_processing;
        assert_eq!(v16_validation.process_state_transition, 0);
        assert_eq!(v16_validation.validate_address_witnesses, 1);
        assert_eq!(v16_validation.validate_shielded_proof, 2);
        assert_eq!(
            v16_validation
                .state_transitions
                .shield_from_asset_lock_state_transition
                .transform_into_action,
            1
        );
        assert_eq!(
            v16_validation
                .state_transitions
                .shield_from_identity_state_transition
                .transform_into_action,
            0
        );
        for (advanced_structure, generation) in [
            (
                v16_validation
                    .state_transitions
                    .identity_create_state_transition
                    .advanced_structure,
                2,
            ),
            (
                v16_validation
                    .state_transitions
                    .identity_update_state_transition
                    .advanced_structure,
                1,
            ),
            (
                v16_validation
                    .state_transitions
                    .identity_create_from_addresses_state_transition
                    .advanced_structure,
                1,
            ),
        ] {
            assert_eq!(advanced_structure, Some(generation));
        }
        assert_eq!(
            v16_validation
                .state_transitions
                .common_validation_methods
                .validate_state_transition_identity_signed,
            2
        );
        for transform_into_action in [
            v16_validation
                .state_transitions
                .identity_create_state_transition
                .transform_into_action,
            v16_validation
                .state_transitions
                .identity_top_up_state_transition
                .transform_into_action,
            v16_validation
                .state_transitions
                .address_funds_from_asset_lock
                .transform_into_action,
        ] {
            assert_eq!(transform_into_action, 0);
        }

        let mut expected = v16.clone();
        expected.protocol_version = mock.protocol_version;
        let validation = &mut expected.drive_abci.validation_and_processing;
        validation.process_state_transition = 1;
        validation.validate_address_witnesses = 2;
        validation.validate_shielded_proof = 3;
        validation
            .state_transitions
            .shield_from_asset_lock_state_transition
            .transform_into_action = 2;
        validation
            .state_transitions
            .shield_from_identity_state_transition
            .transform_into_action = 1;
        validation
            .state_transitions
            .identity_create_state_transition
            .advanced_structure = Some(3);
        validation
            .state_transitions
            .identity_update_state_transition
            .advanced_structure = Some(2);
        validation
            .state_transitions
            .identity_create_from_addresses_state_transition
            .advanced_structure = Some(2);
        validation
            .state_transitions
            .common_validation_methods
            .validate_state_transition_identity_signed = 3;
        validation
            .state_transitions
            .identity_create_state_transition
            .transform_into_action = 1;
        validation
            .state_transitions
            .identity_top_up_state_transition
            .transform_into_action = 1;
        validation
            .state_transitions
            .address_funds_from_asset_lock
            .transform_into_action = 1;
        assert_eq!(format!("{mock:?}"), format!("{expected:?}"));
    }
}
