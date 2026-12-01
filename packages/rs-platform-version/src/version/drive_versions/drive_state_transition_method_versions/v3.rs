use crate::version::drive_versions::drive_state_transition_method_versions::{
    DriveDocumentFromActionVersions,
    DriveStateTransitionActionConvertToHighLevelOperationsMethodVersions,
    DriveStateTransitionMethodVersions, DriveStateTransitionOperationMethodVersions,
};
use crate::version::drive_versions::DriveDataContractOperationMethodVersions;

// This started at protocol 13
pub const DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V3: DriveStateTransitionMethodVersions =
    DriveStateTransitionMethodVersions {
        operations: DriveStateTransitionOperationMethodVersions {
            finalization_tasks: 0,
            contracts: DriveDataContractOperationMethodVersions {
                finalization_tasks: 0,
            },
        },
        convert_to_high_level_operations:
            DriveStateTransitionActionConvertToHighLevelOperationsMethodVersions {
                data_contract_create_transition: 0,
                data_contract_update_transition: 0,
                document_create_transition: 0,
                document_delete_transition: 0,
                document_index_only_delete_transition: 0,
                document_erase_transition: None,
                // PROTOCOL_VERSION_13: v1 rewrites a transferred or purchased
                // DPNS domain document's `records.identity` to the new owner
                // so the username resolves to the buyer. v0 stays for
                // PROTOCOL_VERSION_12 chain replay.
                document_purchase_transition: 1, // changed
                document_replace_transition: 0,
                document_transfer_transition: 1,     // changed
                document_update_price_transition: 1, // changed
                token_burn_transition: 0,
                token_mint_transition: 0,
                token_transfer_transition: 0,
                documents_batch_transition: 0,
                identity_create_transition: 0,
                identity_create_from_addresses_transition: 0,
                identity_credit_transfer_transition: 0,
                identity_credit_withdrawal_transition: 0,
                identity_top_up_transition: 0,
                identity_top_up_from_addresses_transition: 0,
                identity_update_transition: 1,
                identity_key_limits_update_transition: 0,
                contract_user_moderation_transition: 0,
                contract_fee_claim_transition: 0,
                masternode_vote_transition: 0,
                bump_identity_data_contract_nonce: 0,
                bump_identity_nonce: 0,
                partially_use_asset_lock: 0,
                token_freeze_transition: 0,
                token_unfreeze_transition: 0,
                token_emergency_action_transition: 0,
                token_destroy_frozen_funds_transition: 0,
                token_config_update_transition: 0,
                token_claim_transition: 0,
                token_direct_purchase_transition: 0,
                token_set_price_for_direct_purchase_transition: 0,
                token_shield_transition: 0,
                token_unshield_transition: 0,
                token_shielded_transfer_transition: 0,
                token_mint_to_pool_transition: 0,
                token_burn_from_pool_transition: 0,
                token_claim_to_pool_transition: 0,
                token_direct_purchase_to_pool_transition: 0,
                token_place_ask_transition: 0,
                token_fill_ask_transition: 0,
                token_cancel_order_transition: 0,
                token_place_bid_transition: 0,
                token_fill_bid_transition: 0,
                identity_credit_transfer_to_addresses_transition: 0,
                address_funds_transfer_transition: 0,
                address_credit_withdrawal_transition: 0,
                address_funding_from_asset_lock_transition: 0,
                shield_transition: 0,
                shield_from_asset_lock_transition: 0,
                shielded_transfer_transition: 0,
                unshield_transition: 0,
                shielded_withdrawal_transition: 0,
                identity_create_from_shielded_pool_transition: 0,
                shield_from_identity_transition: 0,
                identity_top_up_from_shielded_pool_transition: 0,
                token_shielded_transfer_with_shielded_fee_transition: 0,
                token_unshield_with_shielded_fee_transition: 0,
                token_purchase_from_shielded_pool_transition: 0,
                private_document_create_from_shielded_pool_transition: 0,
            },
        document_from_action: DriveDocumentFromActionVersions {
            document_from_create_transition_action: 0,
            document_from_replace_transition_action: 0,
        },
    };
