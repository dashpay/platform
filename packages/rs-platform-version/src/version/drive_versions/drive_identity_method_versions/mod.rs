use versioned_feature_core::{FeatureVersion, OptionalFeatureVersion};

pub mod v1;
pub mod v2;

#[derive(Clone, Debug, Default)]
pub struct DriveIdentityMethodVersions {
    pub fetch: DriveIdentityFetchMethodVersions,
    pub prove: DriveIdentityProveMethodVersions,
    pub keys: DriveIdentityKeysMethodVersions,
    pub update: DriveIdentityUpdateMethodVersions,
    pub insert: DriveIdentityInsertMethodVersions,
    pub contract_info: DriveIdentityContractInfoMethodVersions,
    pub cost_estimation: DriveIdentityCostEstimationMethodVersions,
    pub withdrawals: DriveIdentityWithdrawalMethodVersions,
}

#[derive(Clone, Debug, Default)]
pub struct DriveIdentityWithdrawalMethodVersions {
    pub document: DriveIdentityWithdrawalDocumentMethodVersions,
    pub transaction: DriveIdentityWithdrawalTransactionMethodVersions,
    pub calculate_current_withdrawal_limit: FeatureVersion,
    /// The total credits history under the withdrawals tree exists from protocol version 14.
    pub record_total_credits_history: OptionalFeatureVersion,
    pub fetch_total_credits_in_platform_a_day_ago: OptionalFeatureVersion,
    /// Record every credit mint (asset locks, epoch Core rewards) in the credit inflows sum
    /// tree the net daily withdrawal limit reads back. The subtree exists from protocol
    /// version 14.
    pub record_credit_inflows: OptionalFeatureVersion,
    /// Record Core blocks' credit pool balances for the Core-anchored withdrawal limit. The
    /// subtree exists from protocol version 14.
    pub record_core_credit_pool_blocks: OptionalFeatureVersion,
    /// Read the recorded Core credit pool balances. Exists from protocol version 14.
    pub fetch_core_credit_pool_balances: OptionalFeatureVersion,
    /// Sum what the queued and broadcast withdrawal transactions take out of Core's credit
    /// pool once mined. Exists from protocol version 14.
    pub fetch_in_flight_withdrawal_amount: OptionalFeatureVersion,
    /// Remove what the withdrawal limits no longer read: expired withdrawal reservations and
    /// credit inflows, and old Core credit pool balances. The last two subtrees exist from
    /// protocol version 14.
    pub remove_expired_withdrawal_limit_entries: OptionalFeatureVersion,
    /// The key of what enters or leaves Platform in a block, in the trees that the daily
    /// withdrawal limit adds up.
    pub withdrawal_flow_expiration: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveIdentityWithdrawalDocumentMethodVersions {
    pub fetch_oldest_withdrawal_documents_by_status: FeatureVersion,
    pub find_withdrawal_documents_by_status_and_transaction_indices: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveIdentityWithdrawalTransactionMethodVersions {
    pub index: DriveIdentityWithdrawalTransactionIndexMethodVersions,
    pub queue: DriveIdentityWithdrawalTransactionQueueMethodVersions,
}

#[derive(Clone, Debug, Default)]
pub struct DriveIdentityWithdrawalTransactionIndexMethodVersions {
    pub fetch_next_withdrawal_transaction_index: FeatureVersion,
    pub add_update_next_withdrawal_transaction_index_operation: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveIdentityWithdrawalTransactionQueueMethodVersions {
    pub add_enqueue_untied_withdrawal_transaction_operations: FeatureVersion,
    pub dequeue_untied_withdrawal_transactions: FeatureVersion,
    pub remove_broadcasted_withdrawal_transactions_after_completion_operations: FeatureVersion,
    pub move_broadcasted_withdrawal_transactions_back_to_queue_operations: FeatureVersion,
    pub has_queued_untied_withdrawal_transactions: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveIdentityContractInfoMethodVersions {
    pub add_potential_contract_info_for_contract_bounded_key: FeatureVersion,
    pub refresh_potential_contract_info_key_references: FeatureVersion,
    pub merge_identity_contract_nonce: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveIdentityCostEstimationMethodVersions {
    pub for_authentication_keys_security_level_in_key_reference_tree: FeatureVersion,
    pub for_balances: FeatureVersion,
    pub for_token_balances: FeatureVersion,
    pub for_token_total_supply: FeatureVersion,
    pub for_contract_info: FeatureVersion,
    pub for_contract_info_group: FeatureVersion,
    pub for_contract_info_group_keys: FeatureVersion,
    pub for_contract_info_group_key_purpose: FeatureVersion,
    pub for_keys_for_identity_id: FeatureVersion,
    pub for_negative_credit: FeatureVersion,
    pub for_purpose_in_key_reference_tree: FeatureVersion,
    pub for_root_key_reference_tree: FeatureVersion,
    pub for_update_revision: FeatureVersion,
    pub for_token_identity_infos: FeatureVersion,
    pub for_token_pre_programmed_distribution: FeatureVersion,
    pub for_root_token_ms_interval_distribution: FeatureVersion,
    pub for_token_perpetual_distribution: FeatureVersion,
    pub for_token_once_per_identity_distribution: FeatureVersion,
    pub for_token_selling_prices: FeatureVersion,
    pub for_token_contract_infos: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveIdentityFetchMethodVersions {
    pub public_key_hashes: DriveIdentityFetchPublicKeyHashesMethodVersions,
    pub attributes: DriveIdentityFetchAttributesMethodVersions,
    pub partial_identity: DriveIdentityFetchPartialIdentityMethodVersions,
    pub full_identity: DriveIdentityFetchFullIdentityMethodVersions,
}

#[derive(Clone, Debug, Default)]
pub struct DriveIdentityFetchPublicKeyHashesMethodVersions {
    pub fetch_full_identities_by_unique_public_key_hashes: FeatureVersion,
    pub fetch_full_identity_by_unique_public_key_hash: FeatureVersion,
    pub fetch_identity_id_by_unique_public_key_hash: FeatureVersion,
    pub fetch_identity_ids_by_non_unique_public_key_hash: FeatureVersion,
    pub fetch_identity_ids_by_unique_public_key_hashes: FeatureVersion,
    pub fetch_serialized_full_identity_by_unique_public_key_hash: FeatureVersion,
    pub has_any_of_unique_public_key_hashes: FeatureVersion,
    pub has_non_unique_public_key_hash: FeatureVersion,
    pub has_non_unique_public_key_hash_already_for_identity: FeatureVersion,
    pub has_unique_public_key_hash: FeatureVersion,
    pub fetch_full_identity_by_non_unique_public_key_hash: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveIdentityFetchAttributesMethodVersions {
    pub revision: FeatureVersion,
    pub nonce: FeatureVersion,
    pub identity_contract_nonce: FeatureVersion,
    pub balance: FeatureVersion,
    pub balance_include_debt: FeatureVersion,
    pub negative_balance: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveIdentityFetchFullIdentityMethodVersions {
    pub fetch_full_identity: OptionalFeatureVersion,
    pub fetch_full_identities: OptionalFeatureVersion,
    /// Reads an identity's balance and revision with the keys a request selects, without a
    /// proof. `None` before protocol version 16.
    pub fetch_identity_with_keys: OptionalFeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveIdentityFetchPartialIdentityMethodVersions {
    pub fetch_identity_revision_with_keys: FeatureVersion,
    pub fetch_identity_balance_with_keys: FeatureVersion,
    pub fetch_identity_balance_with_keys_and_revision: FeatureVersion,
    pub fetch_identity_with_balance: FeatureVersion,
    pub fetch_identity_keys: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveIdentityProveMethodVersions {
    pub full_identity: FeatureVersion,
    pub full_identities: FeatureVersion,
    pub identity_nonce: FeatureVersion,
    pub identity_contract_nonce: FeatureVersion,
    pub identities_contract_keys: FeatureVersion,
    pub prove_full_identities_by_unique_public_key_hashes: FeatureVersion,
    pub prove_full_identity_by_unique_public_key_hash: FeatureVersion,
    pub prove_identity_id_by_unique_public_key_hash: FeatureVersion,
    pub prove_identity_ids_by_unique_public_key_hashes: FeatureVersion,
    pub prove_full_identity_by_non_unique_public_key_hash: FeatureVersion,
    pub prove_full_identity_by_non_unique_public_key_hash_two_proofs: FeatureVersion,
    /// Proves an identity's balance and revision with the keys a request selects, in one
    /// proof. `None` before protocol version 16.
    pub prove_identity_with_keys: OptionalFeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveIdentityKeysMethodVersions {
    pub fetch: DriveIdentityKeysFetchMethodVersions,
    pub prove: DriveIdentityKeysProveMethodVersions,
    pub insert: DriveIdentityKeysInsertMethodVersions,
    pub insert_key_hash_identity_reference: DriveIdentityKeyHashesToIdentityInsertMethodVersions,
    pub budget: DriveIdentityKeysBudgetMethodVersions,
}

/// The remaining budget of budgeted identity keys. The key budgets subtree does not exist before
/// protocol version 14, so earlier tables keep every slot `None`.
#[derive(Clone, Debug, Default)]
pub struct DriveIdentityKeysBudgetMethodVersions {
    /// Writes the full budget of a newly added budgeted key as its remaining budget
    pub insert_identity_key_budget: OptionalFeatureVersion,
    /// Reads the remaining budget of a key
    pub fetch_identity_key_remaining_budget: OptionalFeatureVersion,
    /// Takes what a state transition spent out of the remaining budget of the key that signed it
    pub deduct_from_identity_key_budget: OptionalFeatureVersion,
    /// Estimated layer information for the key budgets subtree of an identity
    pub add_estimation_costs_for_key_budgets: OptionalFeatureVersion,
    /// Reads what is left of the budgets of several keys of one identity, for the query
    pub fetch_identity_keys_remaining_budgets: OptionalFeatureVersion,
    /// Proves what is left of the budgets of several keys of one identity
    pub prove_identity_keys_remaining_budgets: OptionalFeatureVersion,
    /// Raises the remaining budget of a key by the amount its total budget grew.
    pub add_to_identity_key_budget: OptionalFeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveIdentityKeysFetchMethodVersions {
    /// Resolve the payout key of a withdrawal without an output script.
    pub fetch_withdrawal_destination_key: FeatureVersion,
    pub fetch_all_current_identity_keys: FeatureVersion,
    pub fetch_all_identity_keys: FeatureVersion,
    pub fetch_identities_all_keys: FeatureVersion,
    pub fetch_identity_keys: FeatureVersion,
    pub fetch_identities_contract_keys: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveIdentityKeysProveMethodVersions {
    pub prove_identities_all_keys: FeatureVersion,
    pub prove_identity_keys: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveIdentityKeysInsertMethodVersions {
    pub create_key_tree_with_keys: FeatureVersion,
    pub create_new_identity_key_query_trees: FeatureVersion,
    pub insert_key_searchable_references: FeatureVersion,
    pub insert_key_to_storage: FeatureVersion,
    pub insert_new_non_unique_key: FeatureVersion,
    pub insert_new_unique_key: FeatureVersion,
    pub replace_key_in_storage: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveIdentityKeyHashesToIdentityInsertMethodVersions {
    pub add_estimation_costs_for_insert_non_unique_public_key_hash_reference: FeatureVersion,
    pub add_estimation_costs_for_insert_unique_public_key_hash_reference: FeatureVersion,
    pub insert_non_unique_public_key_hash_reference_to_identity: FeatureVersion,
    pub insert_reference_to_non_unique_key: FeatureVersion,
    pub insert_reference_to_unique_key: FeatureVersion,
    pub insert_unique_public_key_hash_reference_to_identity: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveIdentityInsertMethodVersions {
    pub add_new_identity: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveIdentityUpdateMethodVersions {
    pub update_identity_revision: FeatureVersion,
    pub merge_identity_nonce: FeatureVersion,
    pub update_identity_negative_credit_operation: FeatureVersion,
    pub initialize_identity_revision: FeatureVersion,
    pub disable_identity_keys: FeatureVersion,
    pub re_enable_identity_keys: FeatureVersion,
    pub add_new_non_unique_keys_to_identity: FeatureVersion,
    pub add_new_unique_keys_to_identity: FeatureVersion,
    pub add_new_keys_to_identity: FeatureVersion,
    /// Adds keys to a masternode identity. Version 1 (protocol version 15) adds a key whose hash
    /// the identity already holds a non-unique key hash reference for, or that an earlier key of
    /// the same call has, without a second reference.
    pub add_new_keys_to_masternode_identity: FeatureVersion,
    pub insert_identity_balance: FeatureVersion,
    pub initialize_negative_identity_balance: FeatureVersion,
    pub add_to_identity_balance: FeatureVersion,
    pub add_to_previous_balance: FeatureVersion,
    pub apply_balance_change_from_fee_to_identity: FeatureVersion,
    pub remove_from_identity_balance: FeatureVersion,
    pub refresh_identity_key_reference_operations: FeatureVersion,
    /// Rewrites a key with a raised total budget or a later expiry (protocol version 14). Keys
    /// cannot carry limits before v14, so earlier tables keep the slot `None`.
    pub update_identity_key_limits: OptionalFeatureVersion,
}
