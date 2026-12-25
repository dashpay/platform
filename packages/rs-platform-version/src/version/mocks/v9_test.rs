use crate::version::mocks::v7_test::TEST_PLATFORM_V7;
use crate::version::mocks::TEST_PROTOCOL_VERSION_SHIFT_BYTES;
use crate::version::protocol_version::PlatformVersion;

pub const TEST_PROTOCOL_VERSION_9: u32 = (1 << TEST_PROTOCOL_VERSION_SHIFT_BYTES) + 9;

/// Generation zero control for processor parity tests. Keep PV16 fee, batch,
/// address and document rules so the only difference from mock 7 is authorization.
pub const TEST_PLATFORM_V9: PlatformVersion = {
    let mut version = TEST_PLATFORM_V7;
    version.protocol_version = TEST_PROTOCOL_VERSION_9;
    let validation = &mut version.drive_abci.validation_and_processing;
    validation.process_state_transition = 0;
    validation.validate_address_witnesses = 1;
    validation.validate_shielded_proof = 2;
    let transitions = &mut validation.state_transitions;
    transitions
        .shield_from_identity_state_transition
        .transform_into_action = 0;
    transitions
        .identity_create_state_transition
        .advanced_structure = Some(2);
    transitions
        .identity_update_state_transition
        .advanced_structure = Some(1);
    transitions
        .identity_create_from_addresses_state_transition
        .advanced_structure = Some(1);
    transitions
        .identity_create_state_transition
        .transform_into_action = 0;
    transitions
        .identity_top_up_state_transition
        .transform_into_action = 0;
    transitions
        .address_funds_from_asset_lock
        .transform_into_action = 0;
    let batch = &mut transitions.batch_state_transition;
    batch.basic_structure = 0;
    batch.state = 0;
    batch.token_shield_transition_state_validation = 0;
    batch.token_unshield_transition_state_validation = 0;
    batch.token_shielded_transfer_transition_state_validation = 0;
    batch.token_mint_to_pool_transition_state_validation = 0;
    batch.token_burn_from_pool_transition_state_validation = 0;
    batch.token_claim_to_pool_transition_state_validation = 0;
    batch.token_direct_purchase_to_pool_transition_state_validation = 0;
    let ops = &mut version
        .drive
        .methods
        .state_transitions
        .convert_to_high_level_operations;
    ops.token_mint_to_pool_transition = 0;
    ops.token_burn_from_pool_transition = 0;
    version
};
