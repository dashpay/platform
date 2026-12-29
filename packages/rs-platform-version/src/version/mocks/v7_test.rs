use crate::version::mocks::single_item::single_item;
use crate::version::mocks::TEST_PROTOCOL_VERSION_SHIFT_BYTES;
use crate::version::protocol_version::PlatformVersion;
use crate::version::v15::PLATFORM_V15;
use crate::version::v17::PLATFORM_V17;

pub const TEST_PROTOCOL_VERSION_7: u32 = (1 << TEST_PROTOCOL_VERSION_SHIFT_BYTES) + 7;

/// Separate authorization from execution while retaining the legacy wire form
/// and consensus policy. This isolates processor changes from witness activation.
pub const TEST_PLATFORM_V7: PlatformVersion = {
    let mut version = single_item(PLATFORM_V17);
    version.protocol_version = TEST_PROTOCOL_VERSION_7;
    version.consensus = PLATFORM_V15.consensus;
    version
        .dpp
        .state_transition_serialization_versions
        .split_form = None;
    let engine = &mut version.drive_abci.methods.engine;
    engine.init_chain = 0;
    engine.check_tx = 0;
    engine.run_block_proposal = 0;
    engine.consensus_params_update = 2;
    version
        .drive_abci
        .methods
        .state_transition_processing
        .process_raw_state_transitions = 0;
    version
        .drive_abci
        .validation_and_processing
        .state_transition_to_execution_event_for_check_tx = 0;
    version
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::version::mocks::v9_test::TEST_PLATFORM_V9;

    /// The mock differs from the legacy control in its number and in the generations
    /// that separate authorization from execution, and nowhere else, so a run under it compares
    /// exactly those generations with the ones the legacy control selects.
    #[test]
    fn should_differ_from_the_legacy_control_only_in_the_authorization_split() {
        let mock = &TEST_PLATFORM_V7;
        let legacy = &TEST_PLATFORM_V9;
        let legacy_validation = &legacy.drive_abci.validation_and_processing;
        assert_eq!(legacy_validation.process_state_transition, 0);
        assert_eq!(legacy_validation.validate_address_witnesses, 1);
        assert_eq!(legacy_validation.validate_shielded_proof, 2);
        assert_eq!(
            legacy_validation
                .state_transitions
                .shield_from_asset_lock_state_transition
                .transform_into_action,
            3
        );
        assert_eq!(
            legacy_validation
                .state_transitions
                .shield_from_identity_state_transition
                .transform_into_action,
            0
        );
        for (advanced_structure, generation) in [
            (
                legacy_validation
                    .state_transitions
                    .identity_create_state_transition
                    .advanced_structure,
                2,
            ),
            (
                legacy_validation
                    .state_transitions
                    .identity_update_state_transition
                    .advanced_structure,
                1,
            ),
            (
                legacy_validation
                    .state_transitions
                    .identity_create_from_addresses_state_transition
                    .advanced_structure,
                1,
            ),
        ] {
            assert_eq!(advanced_structure, Some(generation));
        }
        assert_eq!(
            legacy_validation
                .state_transitions
                .common_validation_methods
                .validate_state_transition_identity_signed,
            3
        );
        for transform_into_action in [
            legacy_validation
                .state_transitions
                .identity_create_state_transition
                .transform_into_action,
            legacy_validation
                .state_transitions
                .identity_top_up_state_transition
                .transform_into_action,
            legacy_validation
                .state_transitions
                .address_funds_from_asset_lock
                .transform_into_action,
        ] {
            assert_eq!(transform_into_action, 0);
        }

        let mut expected = legacy.clone();
        expected.protocol_version = mock.protocol_version;
        let validation = &mut expected.drive_abci.validation_and_processing;
        validation.process_state_transition = 1;
        validation.validate_address_witnesses = 2;
        validation.validate_shielded_proof = 3;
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
        expected
            .dpp
            .state_transitions
            .documents
            .documents_batch_transition
            .validation
            .validate_base_structure = 1;
        let ops = &mut expected
            .drive
            .methods
            .state_transitions
            .convert_to_high_level_operations;
        ops.token_mint_to_pool_transition = 1;
        ops.token_burn_from_pool_transition = 1;
        let batch = &mut validation.state_transitions.batch_state_transition;
        batch.basic_structure = 1;
        batch.state = 1;
        batch.token_shield_transition_state_validation = 1;
        batch.token_unshield_transition_state_validation = 1;
        batch.token_shielded_transfer_transition_state_validation = 1;
        batch.token_mint_to_pool_transition_state_validation = 1;
        batch.token_burn_from_pool_transition_state_validation = 1;
        batch.token_claim_to_pool_transition_state_validation = 1;
        batch.token_direct_purchase_to_pool_transition_state_validation = 1;
        assert_eq!(format!("{mock:?}"), format!("{expected:?}"));
    }
}
