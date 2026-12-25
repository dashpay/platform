use grovedb_version::version::FeatureVersion;
use versioned_feature_core::OptionalFeatureVersion;

pub mod v1;

#[derive(Clone, Debug, Default)]
pub struct DriveGroupMethodVersions {
    pub fetch: DriveGroupFetchMethodVersions,
    pub prove: DriveGroupProveMethodVersions,
    pub insert: DriveGroupInsertMethodVersions,
    pub cost_estimation: DriveGroupCostEstimationMethodVersions,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAddressFundsMethodVersions {
    pub set_balance_to_address: FeatureVersion,
    pub add_balance_to_address: FeatureVersion,
    pub remove_balance_from_address: FeatureVersion,
    pub fetch_balance_and_nonce: FeatureVersion,
    pub fetch_balances_with_nonces: FeatureVersion,
    pub prove_balance_and_nonce: FeatureVersion,
    pub prove_balances_with_nonces: FeatureVersion,
    pub prove_address_funds_trunk_query: FeatureVersion,
    pub prove_address_funds_branch_query: FeatureVersion,
    pub address_funds_query_min_depth: u8,
    pub address_funds_query_max_depth: u8,
    /// Writes the public key of a `P2pqkh` address to the stored keys tree when the address
    /// has none. `None` before protocol version 16, where the tree does not exist.
    pub store_address_public_key: OptionalFeatureVersion,
    /// Reads the stored public keys of addresses. `None` before protocol version 16.
    pub fetch_address_public_keys: OptionalFeatureVersion,
    /// Proves the stored public keys of addresses. `None` before protocol version 16.
    pub prove_address_public_keys: OptionalFeatureVersion,
    pub cost_estimation: DriveAddressFundsCostEstimationMethodVersions,
}

#[derive(Clone, Debug, Default)]
pub struct DriveGroupFetchMethodVersions {
    pub fetch_action_id_signers_power: FeatureVersion,
    pub fetch_active_action_info: FeatureVersion,
    pub fetch_action_id_info_keep_serialized: FeatureVersion,
    pub fetch_action_id_has_signer: FeatureVersion,
    pub fetch_group_info: FeatureVersion,
    pub fetch_group_infos: FeatureVersion,
    pub fetch_action_infos: FeatureVersion,
    pub fetch_action_signers: FeatureVersion,
    pub fetch_action_is_closed: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveGroupProveMethodVersions {
    pub prove_group_info: FeatureVersion,
    pub prove_group_infos: FeatureVersion,
    pub prove_action_infos: FeatureVersion,
    pub prove_action_signers: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveGroupInsertMethodVersions {
    pub add_new_groups: FeatureVersion,
    pub add_group_action: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveGroupCostEstimationMethodVersions {
    pub for_add_group_action: FeatureVersion,
    pub for_add_group: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAddressFundsCostEstimationMethodVersions {
    pub for_address_balance_update: FeatureVersion,
    /// The layers a stored public key is written through. `None` before protocol version 16.
    pub for_address_public_key_insert: OptionalFeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveShieldedMethodVersions {
    pub insert_note: FeatureVersion,
    pub insert_nullifiers: FeatureVersion,
    pub update_total_balance: FeatureVersion,
    pub record_anchor_if_changed: FeatureVersion,
    pub prune_anchors: FeatureVersion,
    pub has_anchor: FeatureVersion,
    pub has_nullifier: FeatureVersion,
    pub read_total_balance: FeatureVersion,
    pub notes_count: FeatureVersion,
    pub read_latest_recorded_anchor: FeatureVersion,
    pub read_anchors: FeatureVersion,
    pub read_encrypted_notes: FeatureVersion,
    pub prove_notes_count: FeatureVersion,
    pub prove_pool_state: FeatureVersion,
    pub prove_nullifiers: FeatureVersion,
    pub prove_anchors: FeatureVersion,
    pub prove_latest_recorded_anchor: FeatureVersion,
    pub prove_encrypted_notes: FeatureVersion,
}
