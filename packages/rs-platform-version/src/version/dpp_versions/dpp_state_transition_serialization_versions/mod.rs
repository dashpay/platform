use versioned_feature_core::FeatureVersionBounds;

pub mod v1;
pub mod v2;
pub mod v3;
pub mod v4;
pub mod v5;

#[derive(Clone, Debug, Default)]
pub struct DPPStateTransitionSerializationVersions {
    /// Split-form body versions accepted by this protocol.
    pub split_form: Option<FeatureVersionBounds>,
    pub identity_public_key_in_creation: FeatureVersionBounds,
    pub identity_create_from_addresses_state_transition: FeatureVersionBounds,
    pub identity_create_state_transition: FeatureVersionBounds,
    pub identity_update_state_transition: FeatureVersionBounds,
    /// `IdentityKeyLimitsUpdate` (protocol version 14); the transition itself is gated by
    /// `is_allowed`, this only versions its serialization.
    pub identity_key_limits_update_state_transition: FeatureVersionBounds,
    pub identity_top_up_state_transition: FeatureVersionBounds,
    pub identity_top_up_from_addresses_state_transition: FeatureVersionBounds,
    pub identity_credit_withdrawal_state_transition: FeatureVersionBounds,
    pub identity_credit_transfer_state_transition: FeatureVersionBounds,
    pub identity_credit_transfer_to_addresses_state_transition: FeatureVersionBounds,
    pub masternode_vote_state_transition: FeatureVersionBounds,
    pub contract_create_state_transition: FeatureVersionBounds,
    pub contract_update_state_transition: FeatureVersionBounds,
    /// `ContractUserModeration` (protocol version 14): bans and suspends identities on a
    /// moderated contract.
    pub contract_user_moderation_state_transition: FeatureVersionBounds,
    pub contract_fee_claim_state_transition: FeatureVersionBounds,
    pub smart_contract_state_transition: FeatureVersionBounds,
    pub batch_state_transition: FeatureVersionBounds,
    pub document_base_state_transition: FeatureVersionBounds,
    pub document_create_state_transition: DocumentFeatureVersionBounds,
    pub document_replace_state_transition: DocumentFeatureVersionBounds,
    pub document_delete_state_transition: DocumentFeatureVersionBounds,
    /// The indexOnly delete-by-values kind. `None` below PV14 — the kind
    /// does not exist on the wire there (same "didn't always exist" idiom
    /// as `OptionalFeatureVersion`), and the batch basic-structure wire
    /// gate rejects the variant wherever this is `None`.
    pub document_index_only_delete_state_transition: Option<DocumentFeatureVersionBounds>,
    /// The erase kind, which purges the retained revisions of a deleted
    /// keep-history document. `None` below protocol version 15 — the kind does
    /// not exist on the wire there, and the batch basic-structure wire gate
    /// rejects the variant wherever this is `None`.
    pub document_erase_state_transition: Option<DocumentFeatureVersionBounds>,
    pub document_transfer_state_transition: DocumentFeatureVersionBounds,
    pub document_update_price_state_transition: DocumentFeatureVersionBounds,
    pub document_purchase_state_transition: DocumentFeatureVersionBounds,
    pub address_funds_transfer_state_transition: FeatureVersionBounds,
    pub address_funding_from_asset_lock_state_transition: FeatureVersionBounds,
    pub address_credit_withdrawal_state_transition: FeatureVersionBounds,
    pub shield_state_transition: FeatureVersionBounds,
    pub shielded_transfer_state_transition: FeatureVersionBounds,
    pub unshield_state_transition: FeatureVersionBounds,
    pub shield_from_asset_lock_state_transition: FeatureVersionBounds,
    pub shielded_withdrawal_state_transition: FeatureVersionBounds,
    pub identity_create_from_shielded_pool_state_transition: FeatureVersionBounds,
    pub shield_from_identity_state_transition: FeatureVersionBounds,
    pub identity_top_up_from_shielded_pool_state_transition: FeatureVersionBounds,
    /// The identity-less token pool transitions (token pool bundle + credit pool fee bundle);
    /// activation is gated by `TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION`.
    pub token_shielded_transfer_with_shielded_fee_state_transition: FeatureVersionBounds,
    pub token_unshield_with_shielded_fee_state_transition: FeatureVersionBounds,
    pub token_purchase_from_shielded_pool_state_transition: FeatureVersionBounds,
    /// The client builds version 0 without a signed amount or version 1 with it.
    /// The batch's active version range separately gates the claim on the network.
    pub token_claim_to_pool_state_transition: FeatureVersionBounds,
    pub private_document_create_from_shielded_pool_state_transition: FeatureVersionBounds,
}

#[derive(Clone, Debug, Default)]
pub struct DocumentFeatureVersionBounds {
    pub bounds: FeatureVersionBounds,
}
