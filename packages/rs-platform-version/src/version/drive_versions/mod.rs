use crate::version::drive_versions::drive_group_method_versions::{
    DriveAddressFundsMethodVersions, DriveShieldedMethodVersions,
};
use crate::version::FeatureVersion;
use drive_contract_group_method_versions::DriveContractGroupMethodVersions;
use drive_contract_method_versions::DriveContractMethodVersions;
use drive_credit_pool_method_versions::DriveCreditPoolMethodVersions;
use drive_document_method_versions::DriveDocumentMethodVersions;
use drive_group_method_versions::DriveGroupMethodVersions;
use drive_grove_method_versions::DriveGroveMethodVersions;
use drive_identity_method_versions::DriveIdentityMethodVersions;
use drive_state_transition_method_versions::DriveStateTransitionMethodVersions;
use drive_structure_version::DriveStructureVersion;
use drive_token_method_versions::DriveTokenMethodVersions;
use drive_verify_method_versions::DriveVerifyMethodVersions;
use drive_vote_method_versions::DriveVoteMethodVersions;
use grovedb_version::version::GroveVersion;
use versioned_feature_core::OptionalFeatureVersion;

pub mod drive_address_funds_method_versions;
pub mod drive_contract_group_method_versions;
pub mod drive_contract_method_versions;
pub mod drive_credit_pool_method_versions;
pub mod drive_document_method_versions;
pub mod drive_group_method_versions;
pub mod drive_grove_method_versions;
pub mod drive_identity_method_versions;
pub mod drive_state_transition_method_versions;
pub mod drive_structure_version;
pub mod drive_token_method_versions;
pub mod drive_verify_method_versions;
pub mod drive_vote_method_versions;
pub mod v1;
pub mod v10;
pub mod v11;
pub mod v12;
pub mod v13;
pub mod v2;
pub mod v3;
pub mod v4;
pub mod v5;
pub mod v6;
pub mod v7;
pub mod v8;
pub mod v9;

#[derive(Clone, Debug, Default)]
pub struct DriveVersion {
    pub structure: DriveStructureVersion,
    pub methods: DriveMethodVersions,
    pub grove_methods: DriveGroveMethodVersions,
    pub grove_version: GroveVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveMethodVersions {
    pub initialization: DriveInitializationMethodVersions,
    pub credit_pools: DriveCreditPoolMethodVersions,
    pub protocol_upgrade: DriveProtocolUpgradeVersions,
    pub prefunded_specialized_balances: DrivePrefundedSpecializedMethodVersions,
    pub balances: DriveBalancesMethodVersions,
    pub document: DriveDocumentMethodVersions,
    pub vote: DriveVoteMethodVersions,
    pub contract: DriveContractMethodVersions,
    pub fees: DriveFeesMethodVersions,
    pub estimated_costs: DriveEstimatedCostsMethodVersions,
    pub asset_lock: DriveAssetLockMethodVersions,
    pub verify: DriveVerifyMethodVersions,
    pub identity: DriveIdentityMethodVersions,
    pub token: DriveTokenMethodVersions,
    pub platform_system: DrivePlatformSystemMethodVersions,
    pub operations: DriveOperationsMethodVersion,
    pub batch_operations: DriveBatchOperationsMethodVersion,
    pub fetch: DriveFetchMethodVersions,
    pub prove: DriveProveMethodVersions,
    pub state_transitions: DriveStateTransitionMethodVersions,
    pub platform_state: DrivePlatformStateMethodVersions,
    pub group: DriveGroupMethodVersions,
    pub contract_group: DriveContractGroupMethodVersions,
    pub address_funds: DriveAddressFundsMethodVersions,
    pub shielded: DriveShieldedMethodVersions,
    pub saved_block_transactions: DriveSavedBlockTransactionsMethodVersions,
}

#[derive(Clone, Debug, Default)]
pub struct DrivePlatformStateMethodVersions {
    pub fetch_platform_state_bytes: FeatureVersion,
    pub store_platform_state_bytes: FeatureVersion,
    pub fetch_platform_state_recent_bytes: FeatureVersion,
    pub store_platform_state_recent_bytes: FeatureVersion,
    pub fetch_platform_state_entries_bytes: FeatureVersion,
    pub store_platform_state_entry_bytes: FeatureVersion,
    pub delete_platform_state_entry: FeatureVersion,
    pub store_consensus_params_bytes: FeatureVersion,
    pub fetch_consensus_params_bytes: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveSavedBlockTransactionsMethodVersions {
    pub store_address_balances: FeatureVersion,
    pub fetch_address_balances: FeatureVersion,
    /// Wire format of the compacted address-balance-changes proof. 0 emits a
    /// single GroveDB proof; 1 emits the two-proof
    /// `CompactedAddressBalanceProof` bincode envelope (predecessor +
    /// forward). Must move in lockstep with
    /// `DriveVerifyAddressFundsMethodVersions::verify_compacted_address_balance_changes`,
    /// which selects the matching decoder on the client side.
    pub prove_compacted_address_balance_changes: FeatureVersion,
    pub compact_address_balances: FeatureVersion,
    pub cleanup_expired_address_balances: FeatureVersion,
    /// Maximum number of blocks to store before compaction is triggered
    pub max_blocks_before_compaction: u16,
    /// Maximum number of address balance entries before compaction is triggered
    pub max_addresses_before_compaction: u32,
}

#[derive(Clone, Debug, Default)]
pub struct DriveDataContractOperationMethodVersions {
    pub finalization_tasks: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveFetchMethodVersions {
    pub fetch_elements: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveProveMethodVersions {
    pub prove_elements: FeatureVersion,
    pub prove_multiple_state_transition_results: FeatureVersion,
    /// Also selects the layout `verify_state_transition_was_executed_with_proof`
    /// expects from a producer at this version: from 1, the proof of an owned,
    /// fee-paying transition carries the owner's credit balance. A new generation
    /// needs a mapping in `Drive::proof_carries_owner_balance`, which refuses an
    /// unmapped one with `UnknownVersionMismatch`.
    pub prove_state_transition: FeatureVersion,
    /// Merged final-state proof for a V1 batch when the item limit exceeds one.
    pub prove_batch_state_transition: OptionalFeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DrivePrefundedSpecializedMethodVersions {
    pub fetch_single: FeatureVersion,
    pub prove_single: FeatureVersion,
    pub add_prefunded_specialized_balance: FeatureVersion,
    pub add_prefunded_specialized_balance_operations: FeatureVersion,
    pub deduct_from_prefunded_specialized_balance: FeatureVersion,
    pub deduct_from_prefunded_specialized_balance_operations: FeatureVersion,
    pub estimated_cost_for_prefunded_specialized_balance_update: FeatureVersion,
    pub empty_prefunded_specialized_balance: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveBalancesMethodVersions {
    /// Proves the total credits item with what a client adds the unpaid rewards from.
    pub prove_total_credits_in_platform: FeatureVersion,
    pub add_to_system_credits: FeatureVersion,
    pub add_to_system_credits_operations: FeatureVersion,
    pub remove_from_system_credits: FeatureVersion,
    pub remove_from_system_credits_operations: FeatureVersion,
    pub calculate_total_credits_balance: FeatureVersion,
    /// Reads the total credits item alone, unbilled.
    pub fetch_total_system_credits: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAssetLockMethodVersions {
    pub add_asset_lock_outpoint: FeatureVersion,
    pub add_estimation_costs_for_adding_asset_lock: FeatureVersion,
    pub fetch_asset_lock_outpoint_info: FeatureVersion,
    pub prove_asset_lock_outpoint_info: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveFeesMethodVersions {
    pub calculate_fee: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DrivePlatformSystemMethodVersions {
    pub estimation_costs: DriveSystemEstimationCostsMethodVersions,
    /// Reads the chain locked Core height at which Platform first saw a Core fork active.
    /// `None` (not active) before protocol version 15.
    pub fetch_core_fork_activation_height: OptionalFeatureVersion,
    /// Records the chain locked Core height at which Platform first saw a Core fork active.
    /// `None` (not active) before protocol version 15.
    pub store_core_fork_activation_height: OptionalFeatureVersion,
    /// Reads what the last blocks settle for the next ones. `None` (not active) before protocol
    /// version 18.
    pub fetch_block_schedule: OptionalFeatureVersion,
    /// Writes what a block settles for the next ones. `None` (not active) before protocol
    /// version 18.
    pub store_block_schedule: OptionalFeatureVersion,
    /// Reads the validators of the last block and of the next ones. `None` (not active) before
    /// protocol version 18.
    pub fetch_validator_terms: OptionalFeatureVersion,
    /// Writes the validators of the last block and of the next ones. `None` (not active) before
    /// protocol version 18.
    pub store_validator_terms: OptionalFeatureVersion,
    /// Reads the marks of the last days, each the first block of a stretch of time. `None` (not
    /// active) before protocol version 18.
    pub fetch_block_marks: OptionalFeatureVersion,
    /// Writes these marks. `None` (not active) before protocol version 18.
    pub store_block_marks: OptionalFeatureVersion,
    /// Stores the random values a block asks its seed for, until the next block draws them.
    /// `None` (not active) before protocol version 17.
    pub store_pending_random_requests: OptionalFeatureVersion,
    /// Reads the random values the last block asked its seed for. `None` (not active) before
    /// protocol version 17.
    pub fetch_pending_random_requests: OptionalFeatureVersion,
    /// Removes the stored random requests once they are drawn. `None` (not active) before
    /// protocol version 17.
    pub delete_pending_random_requests: OptionalFeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveOperationsMethodVersion {
    pub rollback_transaction: FeatureVersion,
    pub drop_cache: FeatureVersion,
    pub commit_transaction: FeatureVersion,
    pub apply_partial_batch_low_level_drive_operations: FeatureVersion,
    pub apply_partial_batch_grovedb_operations: FeatureVersion,
    pub apply_batch_low_level_drive_operations: FeatureVersion,
    pub apply_batch_grovedb_operations: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveBatchOperationsMethodVersion {
    pub convert_drive_operations_to_grove_operations: FeatureVersion,
    pub apply_drive_operations: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveSystemEstimationCostsMethodVersions {
    pub for_total_system_credits_update: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveInitializationMethodVersions {
    pub create_initial_state_structure: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveProtocolUpgradeVersions {
    pub clear_version_information: FeatureVersion,
    pub fetch_versions_with_counter: FeatureVersion,
    pub fetch_proved_versions_with_counter: FeatureVersion,
    pub fetch_validator_version_votes: FeatureVersion,
    pub fetch_proved_validator_version_votes: FeatureVersion,
    pub remove_validators_proposed_app_versions: FeatureVersion,
    pub update_validator_proposed_app_version: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveEstimatedCostsMethodVersions {
    pub add_estimation_costs_for_levels_up_to_contract: FeatureVersion,
    pub add_estimation_costs_for_levels_up_to_contract_document_type_excluded: FeatureVersion,
    pub add_estimation_costs_for_contested_document_tree_levels_up_to_contract: FeatureVersion,
    pub add_estimation_costs_for_contested_document_tree_levels_up_to_contract_document_type_excluded:
        FeatureVersion,
}
