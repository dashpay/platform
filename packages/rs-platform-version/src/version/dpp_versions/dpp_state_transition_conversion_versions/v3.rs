use crate::version::dpp_versions::dpp_state_transition_conversion_versions::DPPStateTransitionConversionVersions;

/// Protocol version 16: the identity create, create from addresses and update builders 1
/// refuse a disabled key, which a key in creation cannot carry.
pub const STATE_TRANSITION_CONVERSION_VERSIONS_V3: DPPStateTransitionConversionVersions =
    DPPStateTransitionConversionVersions {
        identity_to_identity_create_transition: 0,
        identity_to_identity_top_up_transition: 0,
        identity_to_identity_transfer_transition: 0,
        identity_to_identity_withdrawal_transition: 1,
        identity_to_identity_create_transition_with_signer: 1,
        inputs_to_identity_create_from_addresses_transition_with_signer: 1,
        identity_to_identity_update_transition_with_signer: 1,
        address_funds_to_address_funds_transfer_transition: 0,
        identity_to_identity_top_up_from_addresses_transition: 0,
        address_funding_from_asset_lock_transition: 0,
    };
