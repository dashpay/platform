pub mod v1;
pub mod v2;
pub mod v3;
pub mod v4;
pub mod v5;
pub mod v6;
pub mod v7;

use crate::version::drive_versions::DriveDataContractOperationMethodVersions;
use versioned_feature_core::{FeatureVersion, OptionalFeatureVersion};

#[derive(Clone, Debug, Default)]
pub struct DriveStateTransitionMethodVersions {
    pub operations: DriveStateTransitionOperationMethodVersions,
    pub convert_to_high_level_operations:
        DriveStateTransitionActionConvertToHighLevelOperationsMethodVersions,
    pub document_from_action: DriveDocumentFromActionVersions,
}

/// Versions of the action → `Document` conversions. Generation 1 stamps the
/// built document with the data contract version its bytes conform to
/// (create assigns, replace re-assigns); it must only be selected by
/// platform versions whose document serialization format writes the stamp
/// (format 3, protocol v14+). Replace generation 2 (protocol v16) also records
/// as `$editorId` the identity writing the replace when it is not the
/// document's owner, which only format 3 holds.
#[derive(Clone, Debug, Default)]
pub struct DriveDocumentFromActionVersions {
    pub document_from_create_transition_action: FeatureVersion,
    pub document_from_replace_transition_action: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveStateTransitionActionConvertToHighLevelOperationsMethodVersions {
    pub data_contract_create_transition: FeatureVersion,
    pub data_contract_update_transition: FeatureVersion,
    pub document_create_transition: FeatureVersion,
    pub document_delete_transition: FeatureVersion,
    pub document_index_only_delete_transition: FeatureVersion,
    /// The erase kind, absent before protocol version 15.
    pub document_erase_transition: OptionalFeatureVersion,
    pub document_purchase_transition: FeatureVersion,
    pub document_replace_transition: FeatureVersion,
    pub document_transfer_transition: FeatureVersion,
    pub document_update_price_transition: FeatureVersion,
    pub token_burn_transition: FeatureVersion,
    pub token_mint_transition: FeatureVersion,
    pub token_transfer_transition: FeatureVersion,
    /// The conversion of a transfer of fee shares (a `share` item of a batch) to Drive
    /// operations: the signer's nonce, then the two holdings as the transfer leaves them, and
    /// the signer's offer where the transfer lowers it. `None` before protocol version 16,
    /// where the kind does not exist.
    pub share_transfer_transition: OptionalFeatureVersion,
    /// The conversion of an offer of fee shares for sale (a `share` item of a batch) to Drive
    /// operations: the signer's nonce, then its offer, written or removed. `None` before
    /// protocol version 16, where the kind does not exist.
    pub share_set_price_transition: OptionalFeatureVersion,
    /// The conversion of a purchase of fee shares (a `share` item of a batch) to Drive
    /// operations: the buyer's nonce, the two holdings, the seller's offer and the price from
    /// the buyer's balance to the seller's. `None` before protocol version 16, where the kind
    /// does not exist.
    pub share_purchase_transition: OptionalFeatureVersion,
    pub documents_batch_transition: FeatureVersion,
    pub identity_create_transition: FeatureVersion,
    pub identity_create_from_addresses_transition: FeatureVersion,
    pub identity_credit_transfer_transition: FeatureVersion,
    pub identity_credit_withdrawal_transition: FeatureVersion,
    pub identity_top_up_transition: FeatureVersion,
    pub identity_top_up_from_addresses_transition: FeatureVersion,
    pub identity_update_transition: FeatureVersion,
    pub identity_key_limits_update_transition: FeatureVersion,
    pub contract_user_moderation_transition: FeatureVersion,
    pub contract_fee_claim_transition: FeatureVersion,
    pub smart_contract_transition: FeatureVersion,
    pub masternode_vote_transition: FeatureVersion,
    pub bump_identity_data_contract_nonce: FeatureVersion,
    pub bump_identity_nonce: FeatureVersion,
    pub partially_use_asset_lock: FeatureVersion,
    pub token_freeze_transition: FeatureVersion,
    pub token_unfreeze_transition: FeatureVersion,
    pub token_emergency_action_transition: FeatureVersion,
    pub token_destroy_frozen_funds_transition: FeatureVersion,
    pub token_config_update_transition: FeatureVersion,
    pub token_claim_transition: FeatureVersion,
    pub token_direct_purchase_transition: FeatureVersion,
    pub token_set_price_for_direct_purchase_transition: FeatureVersion,
    pub token_shield_transition: FeatureVersion,
    pub token_unshield_transition: FeatureVersion,
    pub token_shielded_transfer_transition: FeatureVersion,
    pub token_mint_to_pool_transition: FeatureVersion,
    pub token_burn_from_pool_transition: FeatureVersion,
    pub token_claim_to_pool_transition: FeatureVersion,
    pub token_direct_purchase_to_pool_transition: FeatureVersion,
    pub identity_credit_transfer_to_addresses_transition: FeatureVersion,
    pub address_funds_transfer_transition: FeatureVersion,
    pub address_credit_withdrawal_transition: FeatureVersion,
    pub address_funding_from_asset_lock_transition: FeatureVersion,
    pub shield_transition: FeatureVersion,
    pub shield_from_asset_lock_transition: FeatureVersion,
    pub shielded_transfer_transition: FeatureVersion,
    pub unshield_transition: FeatureVersion,
    pub shielded_withdrawal_transition: FeatureVersion,
    pub identity_create_from_shielded_pool_transition: FeatureVersion,
    pub shield_from_identity_transition: FeatureVersion,
    pub identity_top_up_from_shielded_pool_transition: FeatureVersion,
    pub token_shielded_transfer_with_shielded_fee_transition: FeatureVersion,
    pub token_unshield_with_shielded_fee_transition: FeatureVersion,
    pub token_purchase_from_shielded_pool_transition: FeatureVersion,
    pub private_document_create_from_shielded_pool_transition: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveStateTransitionOperationMethodVersions {
    pub finalization_tasks: FeatureVersion,
    pub contracts: DriveDataContractOperationMethodVersions,
}
