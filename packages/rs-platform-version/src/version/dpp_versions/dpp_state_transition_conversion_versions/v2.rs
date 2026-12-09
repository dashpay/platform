use crate::version::dpp_versions::dpp_state_transition_conversion_versions::DPPStateTransitionConversionVersions;

pub const STATE_TRANSITION_CONVERSION_VERSIONS_V2: DPPStateTransitionConversionVersions =
    DPPStateTransitionConversionVersions {
        identity_to_identity_create_transition: 0,
        identity_to_identity_top_up_transition: 0,
        identity_to_identity_transfer_transition: 0,
        identity_to_identity_withdrawal_transition: 1,
        identity_to_identity_create_transition_with_signer: 0,
        inputs_to_identity_create_from_addresses_transition_with_signer: 0,
        identity_to_identity_update_transition_with_signer: 0,
        address_funds_to_address_funds_transfer_transition: 0,
        identity_to_identity_top_up_from_addresses_transition: 0,
        address_funding_from_asset_lock_transition: 0,
    };
