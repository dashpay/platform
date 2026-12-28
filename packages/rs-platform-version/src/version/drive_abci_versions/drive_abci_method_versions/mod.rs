use versioned_feature_core::{FeatureVersion, OptionalFeatureVersion};

pub mod v1;
pub mod v10;
pub mod v11;
pub mod v12;
pub mod v13;
pub mod v14;
pub mod v2;
pub mod v3;
pub mod v4;
pub mod v5;
pub mod v6;
pub mod v7;
pub mod v8;
pub mod v9;

#[derive(Clone, Debug, Default)]
pub struct DriveAbciMethodVersions {
    pub engine: DriveAbciEngineMethodVersions,
    pub initialization: DriveAbciInitializationMethodVersions,
    pub core_based_updates: DriveAbciCoreBasedUpdatesMethodVersions,
    pub protocol_upgrade: DriveAbciProtocolUpgradeMethodVersions,
    pub block_fee_processing: DriveAbciBlockFeeProcessingMethodVersions,
    pub tokens_processing: DriveAbciTokensProcessingMethodVersions,
    pub core_chain_lock: DriveAbciCoreChainLockMethodVersionsAndConstants,
    pub core_instant_send_lock: DriveAbciCoreInstantSendLockMethodVersions,
    pub fee_pool_inwards_distribution: DriveAbciFeePoolInwardsDistributionMethodVersions,
    pub fee_pool_outwards_distribution: DriveAbciFeePoolOutwardsDistributionMethodVersions,
    pub withdrawals: DriveAbciIdentityCreditWithdrawalMethodVersions,
    pub voting: DriveAbciVotingMethodVersions,
    pub state_transition_processing: DriveAbciStateTransitionProcessingMethodVersions,
    pub epoch: DriveAbciEpochMethodVersions,
    pub block_start: DriveAbciBlockStartMethodVersions,
    pub block_end: DriveAbciBlockEndMethodVersions,
    pub platform_state_storage: DriveAbciPlatformStateStorageMethodVersions,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciPlatformStateStorageMethodVersions {
    pub fetch_platform_state: FeatureVersion,
    pub store_platform_state: FeatureVersion,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct DriveAbciEngineMethodVersions {
    pub init_chain: FeatureVersion,
    pub check_tx: FeatureVersion,
    pub run_block_proposal: FeatureVersion,
    pub finalize_block_proposal: FeatureVersion,
    pub consensus_params_update: FeatureVersion,
    /// What a validator says of the order of a block that nobody ran yet. `None` (not active)
    /// before protocol version 18.
    pub order_rules: OptionalFeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciCoreBasedUpdatesMethodVersions {
    pub update_core_info: FeatureVersion,
    pub update_masternode_list: FeatureVersion,
    /// The step of `update_masternode_list` that applies Core's diff to the masternode lists of
    /// the platform state and returns the diff the masternode identities are updated from. Every
    /// generation of `update_masternode_list` runs the generation selected here.
    pub update_state_masternode_list: FeatureVersion,
    pub update_quorum_info: FeatureVersion,
    pub masternode_updates: DriveAbciMasternodeIdentitiesUpdatesMethodVersions,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciMasternodeIdentitiesUpdatesMethodVersions {
    pub get_voter_identity_key: FeatureVersion,
    pub get_operator_identity_keys: FeatureVersion,
    pub get_owner_identity_withdrawal_key: FeatureVersion,
    pub get_owner_identity_owner_key: FeatureVersion,
    pub get_voter_identifier_from_masternode_list_item: FeatureVersion,
    pub get_operator_identifier_from_masternode_list_item: FeatureVersion,
    pub create_operator_identity: FeatureVersion,
    pub create_owner_identity: FeatureVersion,
    pub create_voter_identity: FeatureVersion,
    pub disable_identity_keys: FeatureVersion,
    pub update_masternode_identities: FeatureVersion,
    pub update_operator_identity: FeatureVersion,
    pub update_owner_withdrawal_address: FeatureVersion,
    pub update_voter_identity: FeatureVersion,
    /// Reconciles masternode TRANSFER keys with the payout reported by Core from protocol version 16.
    pub reconcile_payout_keys: OptionalFeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciInitializationMethodVersions {
    pub initial_core_height_and_time: FeatureVersion,
    pub create_genesis_state: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciBlockFeeProcessingMethodVersions {
    pub add_process_epoch_change_operations: FeatureVersion,
    pub process_block_fees_and_validate_sum_trees: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciTokensProcessingMethodVersions {
    pub validate_token_aggregated_balance: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciCoreInstantSendLockMethodVersions {
    pub verify_recent_signature_locally: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciCoreChainLockMethodVersionsAndConstants {
    pub choose_quorum: FeatureVersion,
    pub verify_chain_lock: FeatureVersion,
    pub verify_chain_lock_locally: FeatureVersion,
    pub verify_chain_lock_through_core: FeatureVersion,
    pub make_sure_core_is_synced_to_chain_lock: FeatureVersion,
    pub recent_block_count_amount: u32, //what constitutes a recent block, for v0 it's 2.
    /// Dash Core's DKG mining schedule (`llmq/params.h`) of each non-rotating chain lock quorum
    /// type, read by `verify_chain_lock_locally` 1 to find the first core height at which the
    /// quorums Platform holds can change. A quorum type missing from it can change its quorums at
    /// any later height. `None` for the protocol versions that select `verify_chain_lock_locally`
    /// 0, which does not read it.
    pub dkg_mining_schedules: Option<&'static [DkgMiningSchedule]>,
}

/// When Dash Core can mine a commitment of a non-rotating quorum type: at the core heights whose
/// offset in the DKG interval is within the mining window, both ends included.
#[derive(Clone, Copy, Debug)]
pub struct DkgMiningSchedule {
    /// The LLMQ type, as Dash Core numbers it (`llmq_test` is 100)
    pub quorum_type: u8,
    /// The length of the DKG interval in blocks; intervals start at multiples of it
    pub interval: u32,
    /// The first offset in the interval at which a commitment can be mined
    pub mining_window_start: u32,
    /// The last offset in the interval at which a commitment can be mined
    pub mining_window_end: u32,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciFeePoolInwardsDistributionMethodVersions {
    pub add_distribute_block_fees_into_pools_operations: FeatureVersion,
    pub add_distribute_storage_fee_to_epochs_operations: FeatureVersion,
    /// Recycles skipped epochs and spreads archive credits on an epoch change.
    pub add_distribute_archive_fee_to_epochs_operations: OptionalFeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciFeePoolOutwardsDistributionMethodVersions {
    pub add_distribute_fees_from_oldest_unpaid_epoch_pool_to_proposers_operations: FeatureVersion,
    pub add_epoch_pool_to_proposers_payout_operations: FeatureVersion,
    pub find_oldest_epoch_needing_payment: FeatureVersion,
    pub fetch_reward_shares_list_for_masternode: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciEpochMethodVersions {
    pub gather_epoch_info: FeatureVersion,
    /// Settles the validators, parameters and protocol version of the block three heights above,
    /// and records the block's time for its epoch. `None` (not active) before protocol version 18.
    pub advance_block_schedule: OptionalFeatureVersion,
    /// The protocol version of a block, before it runs.
    pub block_protocol_version: FeatureVersion,
    pub get_genesis_time: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciBlockStartMethodVersions {
    pub clear_drive_block_cache: FeatureVersion,
    /// Draws what the last block asked its random seed for, from the seed the block carries,
    /// before the block changes anything else. Selected by the version of the last block.
    /// `None` before protocol version 17, where a block carrying a seed is refused.
    pub draw_pending_random_requests: OptionalFeatureVersion,
    /// Decides before the state transitions which quorum the next block runs under, which
    /// `block_end.validator_set_update` 3 then announces. `None` before protocol version 17,
    /// whose `validator_set_update` decides at the end of the block.
    pub decide_validator_set_rotation: OptionalFeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciBlockEndMethodVersions {
    pub update_state_cache: FeatureVersion,
    pub update_drive_cache: FeatureVersion,
    pub validator_set_update: FeatureVersion,
    pub should_checkpoint: OptionalFeatureVersion,
    pub update_checkpoints: OptionalFeatureVersion,
    pub record_shielded_pool_anchor: OptionalFeatureVersion,
    pub prune_shielded_pool_anchors: OptionalFeatureVersion,
    /// Deletes documents whose type declares a `ttl` once it has passed, after the block's
    /// state transitions. `None` before protocol version 14, where the keyword does not parse.
    pub expire_documents: OptionalFeatureVersion,
    /// Removes the expired windows of `timeRange` indexes with a `ttl`, after the block's
    /// state transitions and the expired documents. `None` before protocol version 16, where
    /// the writes that follow remove them.
    pub drain_expired_time_range_windows: OptionalFeatureVersion,
    /// Records the anchor of every token shielded pool a block touched and prunes that
    /// pool's anchors older than the retention window. `None` before token pools exist.
    pub record_token_shielded_pool_anchors: OptionalFeatureVersion,
    /// Stores the documents a block created with values to draw at random, which the next
    /// block draws. `None` before protocol version 17, where a block collects none.
    pub store_random_requests: OptionalFeatureVersion,
    /// Whether the block left random requests for the next one to draw. `None` before protocol
    /// version 17, where no block does.
    pub has_pending_random_requests: OptionalFeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciVotingMethodVersions {
    pub keep_record_of_finished_contested_resource_vote_poll: FeatureVersion,
    pub clean_up_after_vote_poll_end: FeatureVersion,
    pub clean_up_after_contested_resources_vote_poll_end: FeatureVersion,
    pub check_for_ended_vote_polls: FeatureVersion,
    pub tally_votes_for_contested_document_resource_vote_poll: FeatureVersion,
    pub award_document_to_winner: FeatureVersion,
    pub delay_vote_poll: FeatureVersion,
    pub run_dao_platform_events: FeatureVersion,
    pub remove_votes_for_removed_masternodes: FeatureVersion,
    /// The yes/no poll kind: its tally, its record, its clean-up and the hook a feature acts on
    /// when one of its polls finishes. `None` (not active) before protocol version 15.
    pub tally_votes_for_yes_no_vote_poll: OptionalFeatureVersion,
    pub keep_record_of_finished_yes_no_vote_poll: OptionalFeatureVersion,
    pub clean_up_after_yes_no_vote_polls_end: OptionalFeatureVersion,
    pub on_yes_no_vote_poll_finished: OptionalFeatureVersion,
    /// Advances every emergency switch from the share of the evonodes that flipped it, once per
    /// block, before the block's withdrawal steps and state transitions. `None` (not active)
    /// before protocol version 16.
    pub evaluate_emergency_switches: OptionalFeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciIdentityCreditWithdrawalMethodVersions {
    pub build_untied_withdrawal_transactions_from_documents: FeatureVersion,
    pub dequeue_and_build_unsigned_withdrawal_transactions: FeatureVersion,
    pub fetch_transactions_block_inclusion_status: FeatureVersion,
    pub pool_withdrawals_into_transactions_queue: FeatureVersion,
    pub update_broadcasted_withdrawal_statuses: FeatureVersion,
    pub rebroadcast_expired_withdrawal_documents: FeatureVersion,
    pub append_signatures_and_broadcast_withdrawal_transactions: FeatureVersion,
    pub cleanup_expired_locks_of_withdrawal_amounts: FeatureVersion,
    /// Records the block's credit mints as an inflow that increases the net daily withdrawal
    /// limit's daily maximum; exists from protocol version 14.
    pub record_credit_inflows_for_withdrawals: OptionalFeatureVersion,
    pub record_total_credits_history_for_withdrawals: OptionalFeatureVersion,
    /// Reads the Core blocks the chain lock height advanced over and records each one's credit
    /// pool balance. Feeds the Core-anchored withdrawal limit; called by
    /// `pool_withdrawals_into_transactions_queue` 2; exists from protocol version 14.
    pub scan_core_blocks_for_withdrawals: OptionalFeatureVersion,
    /// How much more Core's credit pool may give up to withdrawals pooled now: a stricter copy
    /// of Core's own unlock limit, less what is queued or broadcast and not completed yet.
    /// Exists from protocol version 14.
    pub calculate_core_anchored_withdrawal_limit: OptionalFeatureVersion,
    /// Whether the next block has withdrawal work waiting (queued transactions to sign or expired
    /// documents to re-queue); drives the `propose_next_block_immediately` hint to Tenderdash.
    /// Not consensus: it never touches the state or the app hash.
    pub has_pending_withdrawal_work: FeatureVersion,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciProtocolUpgradeMethodVersions {
    pub check_for_desired_protocol_upgrade: FeatureVersion,
    pub upgrade_protocol_version_on_epoch_change: FeatureVersion,
    pub perform_events_on_first_block_of_protocol_change: OptionalFeatureVersion,
    pub protocol_version_upgrade_percentage_needed: u64,
}

#[derive(Clone, Debug, Default)]
pub struct DriveAbciStateTransitionProcessingMethodVersions {
    pub execute_event: FeatureVersion,
    pub process_raw_state_transitions: FeatureVersion,
    /// Separate executor for multi-item batches, disabled when absent. Only generation 1 of
    /// `process_raw_state_transitions` and of `check_tx` reaches it: generation 0 knows no batches.
    pub process_batch: OptionalFeatureVersion,
    /// Version of `process_validation_result`, the helper that turns a validated execution event into
    /// a `StateTransitionExecutionResult`. v0 records nothing for paid-invalid / unsuccessful-paid
    /// transitions (pre-v13 parity); v1 records their balance effects (charged fees, adjusted outputs,
    /// applied chargeable-failure credits) into the per-block address-balance updates. The outer
    /// `process_raw_state_transitions` loop is unchanged across the bump, so only this helper is
    /// versioned.
    pub process_validation_result: FeatureVersion,
    pub decode_raw_state_transitions: FeatureVersion,
    pub validate_fees_of_event: FeatureVersion,
    pub store_address_balances_to_recent_block_storage: OptionalFeatureVersion,
    pub cleanup_recent_block_storage_address_balances: OptionalFeatureVersion,
    /// Version of `record_added_balance_outputs`, the method that folds an applied event's
    /// transparent-address credits into the per-block address-balance updates. v0 records only the
    /// long-standing transparent credits (e.g. `IdentityCreditTransferToAddresses`); v1 additionally
    /// records shielded-spend transparent credits (Unshield net output, ShieldFromAssetLock surplus,
    /// IdentityCreateFromShieldedPool fallback). The storage method
    /// (`store_address_balances_to_recent_block_storage`) is unchanged across the bump — only the
    /// recorded set differs.
    pub record_added_balance_outputs: FeatureVersion,
}
