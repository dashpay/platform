use versioned_feature_core::{FeatureVersion, OptionalFeatureVersion};

pub mod v1;
pub mod v2;
pub mod v3;
pub mod v4;
pub mod v5;

#[derive(Clone, Debug, Default)]
pub struct DriveVerifyAssetLockMethodVersions {
    pub verify_asset_lock_outpoint_info: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveVerifyMethodVersions {
    pub asset_lock: DriveVerifyAssetLockMethodVersions,
    pub contract: DriveVerifyContractMethodVersions,
    pub document: DriveVerifyDocumentMethodVersions,
    pub chained_document: DriveVerifyChainedDocumentMethodVersions,
    pub composite_document: DriveVerifyCompositeDocumentMethodVersions,
    pub document_count: DriveVerifyDocumentCountMethodVersions,
    pub document_sum: DriveVerifyDocumentSumMethodVersions,
    pub document_ranked: DriveVerifyDocumentRankedMethodVersions,
    pub identity: DriveVerifyIdentityMethodVersions,
    pub group: DriveVerifyGroupMethodVersions,
    pub contract_group: DriveVerifyContractGroupMethodVersions,
    pub contract_moderation: DriveVerifyContractModerationMethodVersions,
    pub token: DriveVerifyTokenMethodVersions,
    pub single_document: DriveVerifySingleDocumentMethodVersions,
    pub system: DriveVerifySystemMethodVersions,
    pub voting: DriveVerifyVoteMethodVersions,
    pub address_funds: DriveVerifyAddressFundsMethodVersions,
    pub state_transition: DriveVerifyStateTransitionMethodVersions,
    pub shielded: DriveVerifyShieldedMethodVersions,
}

/// Versions for the contract group proof verifiers: one group with its members, and the
/// groups a contract (or its document types and tokens) belongs to.
#[derive(Clone, Debug, Default)]
pub struct DriveVerifyContractGroupMethodVersions {
    pub verify_contract_group_info: FeatureVersion,
    pub verify_contract_group_members: FeatureVersion,
    pub verify_contract_group_memberships_for_contract: FeatureVersion,
}

/// Versions for the contract moderation proof verifiers: one identity's status on a contract
/// (banned, suspended until, or neither) and one page of a contract's banlist or suspensions.
#[derive(Clone, Debug, Default)]
pub struct DriveVerifyContractModerationMethodVersions {
    pub verify_contract_moderation_status: FeatureVersion,
    pub verify_contract_moderation_entries: FeatureVersion,
    pub verify_contract_fee_pots: FeatureVersion,
    pub verify_contract_document_removals: FeatureVersion,
    pub verify_contract_team_actions: FeatureVersion,
    pub verify_contract_team_action_signers: FeatureVersion,
    pub verify_contract_team_action_signature: FeatureVersion,
    pub verify_contract_moderation_action_counts: FeatureVersion,
    /// `verify_contract_fee_share_holding`: one identity's holding of a contract's fee shares,
    /// or that it holds none, as the proof of the claim of a holding shows it. `Some(0)` from
    /// `DRIVE_VERIFY_METHOD_VERSIONS_V5` (protocol version 16), `None` before.
    pub verify_contract_fee_share_holding: OptionalFeatureVersion,
    /// `verify_contract_fee_share_holding_state`: one identity's holding of a contract's fee
    /// shares, the owner fee pot and what was paid out of it, for the query. `None` before
    /// protocol version 16.
    pub verify_contract_fee_share_holding_state: OptionalFeatureVersion,
    /// `verify_contract_fee_share_holders`: one page of the holders of a contract's fee shares,
    /// for the query. `None` before protocol version 16.
    pub verify_contract_fee_share_holders: OptionalFeatureVersion,
    /// `verify_contract_fee_share_offer`: one identity's offer of a contract's fee shares for
    /// sale, or that it has none, as the proof of a `setPrice`, a purchase or a transfer of
    /// fee shares shows it. `Some(0)` from `DRIVE_VERIFY_METHOD_VERSIONS_V5` (protocol version
    /// 16), `None` before.
    pub verify_contract_fee_share_offer: OptionalFeatureVersion,
    /// `verify_contract_fee_share_offers`: one page of the open offers of a contract's fee
    /// shares for sale, for the query. `None` before protocol version 16.
    pub verify_contract_fee_share_offers: OptionalFeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveVerifyShieldedMethodVersions {
    pub verify_shielded_pool_state: FeatureVersion,
    pub verify_shielded_anchors: FeatureVersion,
    pub verify_most_recent_shielded_anchor: FeatureVersion,
    pub verify_shielded_encrypted_notes: FeatureVersion,
    pub verify_shielded_notes_count: FeatureVersion,
    pub verify_shielded_nullifiers: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveVerifyContractMethodVersions {
    pub verify_contract: FeatureVersion,
    pub verify_contract_history: FeatureVersion,
    pub verify_contract_return_serialization: FeatureVersion,
    pub verify_contracts_by_range: FeatureVersion,
    pub verify_contracts_versions: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveVerifyDocumentMethodVersions {
    pub verify_proof: FeatureVersion,
    pub verify_proof_keep_serialized: FeatureVersion,
    pub verify_document_history: FeatureVersion,
    pub verify_start_at_document_in_proof: FeatureVersion,
    /// `verify_private_document_entries`: a proved page of the entries of a private document
    /// type's store. `Some(0)` from `DRIVE_VERIFY_METHOD_VERSIONS_V4` (protocol version 15),
    /// `None` before.
    pub verify_private_document_entries: OptionalFeatureVersion,
}

/// Versions for the chained document query (provable semi-join)
/// prove-path verifier (grovedb-level — the tenderdash composition
/// layer lives in rs-drive-proof-verifier).
#[derive(Clone, Debug, Default)]
pub struct DriveVerifyChainedDocumentMethodVersions {
    pub verify_chained_documents_proof: FeatureVersion,
}

/// Versions for the composite document query (page plus derived
/// sub-queries) prove-path verifier (grovedb-level — the tenderdash
/// composition layer lives in rs-drive-proof-verifier).
#[derive(Clone, Debug, Default)]
pub struct DriveVerifyCompositeDocumentMethodVersions {
    pub verify_composite_documents_proof: FeatureVersion,
}

/// Versions for the `GetDocumentsCount` prove-path verifiers
/// (grovedb-level — the tenderdash composition layer lives in
/// rs-drive-proof-verifier). All three methods are implemented on
/// `DriveDocumentCountQuery` and return `(RootHash, T)`.
#[derive(Clone, Debug, Default)]
pub struct DriveVerifyDocumentCountMethodVersions {
    pub verify_aggregate_count_proof: FeatureVersion,
    pub verify_carrier_aggregate_count_proof: FeatureVersion,
    pub verify_distinct_count_proof: FeatureVersion,
    pub verify_point_lookup_count_proof: FeatureVersion,
    pub verify_primary_key_count_tree_proof: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveVerifyDocumentSumMethodVersions {
    pub verify_aggregate_sum_proof: FeatureVersion,
    pub verify_carrier_aggregate_sum_proof: FeatureVersion,
    pub verify_carrier_aggregate_count_and_sum_proof: FeatureVersion,
    pub verify_aggregate_count_and_sum_proof: FeatureVersion,
    pub verify_primary_key_sum_tree_proof: FeatureVersion,
    pub verify_primary_key_count_sum_tree_proof: FeatureVersion,
    pub verify_point_lookup_sum_proof: FeatureVersion,
    pub verify_distinct_sum_proof: FeatureVersion,
    pub verify_distinct_count_and_sum_proof: FeatureVersion,
    pub verify_point_lookup_count_and_sum_proof: FeatureVersion,
}

/// Versions for the indexed-axis prove-path verifiers: the ranked
/// (top-k) verifier and the boolean-`HAVING` range verifier. Both are
/// implemented on the respective drive query types and delegate to
/// grovedb's unified `verify_path_query` over the query's axis
/// `PathQuery` (`new_axis_top_k` / `new_axis_bounded`).
#[derive(Clone, Debug, Default)]
pub struct DriveVerifyDocumentRankedMethodVersions {
    pub verify_ranked_top_k_proof: FeatureVersion,
    pub verify_having_range_proof: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveVerifyIdentityMethodVersions {
    pub verify_full_identities_by_public_key_hashes: FeatureVersion,
    pub verify_full_identity_by_identity_id: FeatureVersion,
    pub verify_full_identity_by_public_key_hash: FeatureVersion,
    pub verify_identity_balance_for_identity_id: FeatureVersion,
    pub verify_identity_balances_for_identity_ids: FeatureVersion,
    pub verify_identity_balance_revision_and_addresses_from_inputs: FeatureVersion,
    pub verify_identity_id_by_unique_public_key_hash: FeatureVersion,
    pub verify_identity_ids_by_unique_public_key_hashes: FeatureVersion,
    pub verify_identity_keys_by_identity_id: FeatureVersion,
    pub verify_identity_nonce: FeatureVersion,
    pub verify_identity_contract_nonce: FeatureVersion,
    pub verify_identities_contract_keys: FeatureVersion,
    pub verify_identity_revision_for_identity_id: FeatureVersion,
    pub verify_full_identity_by_non_unique_public_key_hash: FeatureVersion,
    pub verify_full_identity_by_non_unique_public_key_hash_two_proofs: FeatureVersion,
    pub verify_identity_id_by_non_unique_public_key_hash: FeatureVersion,
    pub verify_identity_keys_remaining_budgets: FeatureVersion,
    /// Verifies an identity's balance and revision with the keys a request selects. `None`
    /// before protocol version 16.
    pub verify_identity_with_keys: OptionalFeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveVerifyGroupMethodVersions {
    pub verify_group_info: FeatureVersion,
    pub verify_group_infos_in_contract: FeatureVersion,
    pub verify_action_infos: FeatureVersion,
    pub verify_action_signers: FeatureVersion,
    pub verify_action_signers_total_power: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveVerifyTokenMethodVersions {
    pub verify_token_balances_for_identity_ids: FeatureVersion,
    pub verify_token_balances_for_identity_id: FeatureVersion,
    pub verify_token_infos_for_identity_ids: FeatureVersion,
    pub verify_token_infos_for_identity_id: FeatureVersion,
    pub verify_token_statuses: FeatureVersion,
    pub verify_token_total_supply_and_aggregated_identity_balance: FeatureVersion,
    pub verify_token_balance_for_identity_id: FeatureVersion,
    pub verify_token_info_for_identity_id: FeatureVersion,
    pub verify_token_status: FeatureVersion,
    pub verify_token_pre_programmed_distributions: FeatureVersion,
    pub verify_token_direct_selling_price: FeatureVersion,
    pub verify_token_direct_selling_prices: FeatureVersion,
    pub verify_token_perpetual_distribution_last_paid_time: FeatureVersion,
    pub verify_token_contract_info: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveVerifyVoteMethodVersions {
    pub verify_masternode_vote: FeatureVersion,
    pub verify_vote_poll_votes_proof: FeatureVersion,
    pub verify_identity_votes_given_proof: FeatureVersion,
    pub verify_vote_poll_vote_state_proof: FeatureVersion,
    pub verify_contests_proof: FeatureVersion,
    pub verify_vote_polls_by_end_date_proof: FeatureVersion,
    pub verify_specialized_balance: FeatureVersion,
    /// The stored info and tallies of a yes/no poll. `None` (not active) before protocol
    /// version 15.
    pub verify_yes_no_vote_poll_state_proof: OptionalFeatureVersion,
    /// A masternode's vote on a yes/no poll. `None` (not active) before protocol version 15.
    pub verify_masternode_yes_no_vote: OptionalFeatureVersion,
    /// A masternode's answer on a yes/no poll, read by the poll's id. `None` (not active) before
    /// protocol version 15.
    pub verify_identity_yes_no_vote: OptionalFeatureVersion,
    /// The status of every emergency switch. `None` (not active) before protocol version 16.
    pub verify_emergency_switch_statuses_proof: OptionalFeatureVersion,
    /// The evonodes' flips of one emergency switch. `None` (not active) before protocol
    /// version 16.
    pub verify_emergency_switch_flips_proof: OptionalFeatureVersion,
    /// An evonode's vote on an emergency switch against its stored flip. `None` (not active)
    /// before protocol version 16.
    pub verify_masternode_emergency_switch_vote: OptionalFeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveVerifySystemMethodVersions {
    pub verify_epoch_infos: FeatureVersion,
    pub verify_epoch_proposers: FeatureVersion,
    pub verify_elements: FeatureVersion,
    pub verify_total_credits_in_system: FeatureVersion,
    pub verify_upgrade_state: FeatureVersion,
    pub verify_upgrade_vote_status: FeatureVersion,
    pub verify_finalized_epoch_infos: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveVerifySingleDocumentMethodVersions {
    pub verify_proof: FeatureVersion,
    pub verify_proof_keep_serialized: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveVerifyStateTransitionMethodVersions {
    pub verify_state_transition_was_executed_with_proof: FeatureVersion,
    /// Version of `verify_state_transition_prior_state_with_proof` and
    /// `state_transition_prior_state_is_readable`, `None` before the protocol version that
    /// introduces the proof of the state before a state transition's block. It controls client
    /// verification of that state, and which registered transitions a node proves for its
    /// clients while it finalizes a block: an optional, node-local proof. No block's acceptance,
    /// fees, results or state depend on it, so it cannot change consensus.
    pub verify_state_transition_prior_state_with_proof: OptionalFeatureVersion,
    /// `verify_fee_share_item`: the proof of a batch of one fee share item, a transfer, the
    /// setting of a price or a purchase. `Some(0)` from `DRIVE_VERIFY_METHOD_VERSIONS_V5`
    /// (protocol version 16), `None` before.
    pub verify_fee_share_item: OptionalFeatureVersion,
    /// `verify_owner_pot_claim_shows_fee_shares`: whether the state the proof of a claim of a
    /// contract's owner fee pot is of holds fee shares of the contract. A client asks it to
    /// find out that its copy of the contract is from before the contract declared them.
    /// `Some(0)` from `DRIVE_VERIFY_METHOD_VERSIONS_V5` (protocol version 16), `None` before.
    pub verify_owner_pot_claim_shows_fee_shares: OptionalFeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveVerifyAddressFundsMethodVersions {
    pub verify_address_info: FeatureVersion,
    pub verify_addresses_infos: FeatureVersion,
    pub verify_address_funds_trunk_query: FeatureVersion,
    pub verify_address_funds_branch_query: FeatureVersion,
    pub verify_recent_address_balance_changes: FeatureVersion,
    pub verify_compacted_address_balance_changes: FeatureVersion,
    /// Verifies a proof of the stored public keys of addresses. `None` before protocol
    /// version 16, where no address has a stored key.
    pub verify_address_public_keys: OptionalFeatureVersion,
}
