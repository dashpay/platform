use crate::version::drive_abci_versions::drive_abci_method_versions::{
    DriveAbciBlockEndMethodVersions, DriveAbciBlockFeeProcessingMethodVersions,
    DriveAbciBlockStartMethodVersions, DriveAbciCoreBasedUpdatesMethodVersions,
    DriveAbciCoreChainLockMethodVersionsAndConstants, DriveAbciCoreInstantSendLockMethodVersions,
    DriveAbciEngineMethodVersions, DriveAbciEpochMethodVersions,
    DriveAbciFeePoolInwardsDistributionMethodVersions,
    DriveAbciFeePoolOutwardsDistributionMethodVersions,
    DriveAbciIdentityCreditWithdrawalMethodVersions, DriveAbciInitializationMethodVersions,
    DriveAbciMasternodeIdentitiesUpdatesMethodVersions, DriveAbciMethodVersions,
    DriveAbciPlatformStateStorageMethodVersions, DriveAbciProtocolUpgradeMethodVersions,
    DriveAbciStateTransitionProcessingMethodVersions, DriveAbciTokensProcessingMethodVersions,
    DriveAbciVotingMethodVersions,
};

/// Drive ABCI method versions 10. Introduced in protocol v14: turns on
/// `record_total_credits_history_for_withdrawals` (`Some(0)`), the per-block record of the total
/// credits in Platform that the day-lagged daily withdrawal limit reads, and bumps
/// `cleanup_expired_locks_of_withdrawal_amounts` to 1 so the per-block cleanup also prunes the
/// expired entries of the credit inflows sum tree the net daily withdrawal limit reads and the
/// Core credit pool balances older than the Core-anchored limit's window, and
/// bumps `rebroadcast_expired_withdrawal_documents` to 2 so an expired withdrawal whose
/// payout is below Core's dust threshold is marked FAILED instead of re-signed forever.
/// `pool_withdrawals_into_transactions_queue` 2 pools only what also fits the Core-anchored
/// withdrawal limit (`calculate_core_anchored_withdrawal_limit`, `Some(0)`), fed by
/// `scan_core_blocks_for_withdrawals` (`Some(0)`), which records Core's credit pool balance per
/// Core block.
/// `decode_raw_state_transitions` 1 refuses bytes left over after a raw state transition.
/// `add_distribute_storage_fee_to_epochs_operations` 1 claws each pending storage refund back
/// from the epochs it was priced for.
/// `create_owner_identity` 2 and `update_masternode_identities` 1 decide the owner identity of
/// the masternodes Dash Core lists from v24 on, on which version 1 fails: none without an owner
/// address (a shared masternode), the version 1 identity for a legacy payout address or a sole
/// payout with a matching P2PKH script, and only the OWNER key for other payout lists.
/// Payout-list changes reconcile TRANSFER keys: retain, re-enable or add the supported sole
/// recipient and disable obsolete authority; split, empty or unsupported lists disable all
/// TRANSFER keys while preserving OWNER and balance. Historical updater behavior and legacy
/// payout-address rotation remain unchanged.
/// Everything else matches `DRIVE_ABCI_METHOD_VERSIONS_V9`.
pub const DRIVE_ABCI_METHOD_VERSIONS_V10: DriveAbciMethodVersions = DriveAbciMethodVersions {
    engine: DriveAbciEngineMethodVersions {
        init_chain: 0,
        check_tx: 0,
        run_block_proposal: 0,
        finalize_block_proposal: 0,
        consensus_params_update: 1,
        order_rules: None,
    },
    initialization: DriveAbciInitializationMethodVersions {
        initial_core_height_and_time: 0,
        create_genesis_state: 1,
    },
    core_based_updates: DriveAbciCoreBasedUpdatesMethodVersions {
        update_core_info: 0,
        update_masternode_list: 1,
        update_state_masternode_list: 1, // resolves nested platform ports before storing masternodes
        update_quorum_info: 0,
        masternode_updates: DriveAbciMasternodeIdentitiesUpdatesMethodVersions {
            get_voter_identity_key: 0,
            get_operator_identity_keys: 0,
            get_owner_identity_withdrawal_key: 0,
            get_owner_identity_owner_key: 0,
            get_voter_identifier_from_masternode_list_item: 0,
            get_operator_identifier_from_masternode_list_item: 0,
            create_operator_identity: 0,
            create_owner_identity: 2, // no owner identity without an owner; TRANSFER authority requires a sole supported payout
            create_voter_identity: 0,
            disable_identity_keys: 0,
            update_masternode_identities: 1, // tolerates absent owner identities and reconciles payout-list TRANSFER authority
            update_operator_identity: 0,
            reconcile_payout_keys: None,
            update_owner_withdrawal_address: 1,
            update_voter_identity: 0,
        },
    },
    protocol_upgrade: DriveAbciProtocolUpgradeMethodVersions {
        check_for_desired_protocol_upgrade: 1,
        upgrade_protocol_version_on_epoch_change: 0,
        perform_events_on_first_block_of_protocol_change: Some(2), // changed: empties the contract cache first, so no read is billed at a fee cached under the old fee schedule
        protocol_version_upgrade_percentage_needed: 67,
    },
    block_fee_processing: DriveAbciBlockFeeProcessingMethodVersions {
        add_process_epoch_change_operations: 0,
        process_block_fees_and_validate_sum_trees: 1,
    },
    tokens_processing: DriveAbciTokensProcessingMethodVersions {
        validate_token_aggregated_balance: 0,
    },
    core_chain_lock: DriveAbciCoreChainLockMethodVersionsAndConstants {
        choose_quorum: 0,
        verify_chain_lock: 0,
        verify_chain_lock_locally: 0,
        verify_chain_lock_through_core: 0,
        make_sure_core_is_synced_to_chain_lock: 0,
        recent_block_count_amount: 2,
        dkg_mining_schedules: None,
    },
    core_instant_send_lock: DriveAbciCoreInstantSendLockMethodVersions {
        verify_recent_signature_locally: 0,
    },
    fee_pool_inwards_distribution: DriveAbciFeePoolInwardsDistributionMethodVersions {
        add_distribute_block_fees_into_pools_operations: 1, // changed in v14: document ttl storage fees go to the lifetime storage fee pools
        add_distribute_archive_fee_to_epochs_operations: None,
        add_distribute_storage_fee_to_epochs_operations: 1, // changed in v14: claws each pending refund back from the epochs it was priced for
    },
    fee_pool_outwards_distribution: DriveAbciFeePoolOutwardsDistributionMethodVersions {
        add_distribute_fees_from_oldest_unpaid_epoch_pool_to_proposers_operations: 1,
        add_epoch_pool_to_proposers_payout_operations: 1, // changed: payouts are credited by the block's apply_drive_operations, which routes repaid identity debt; valid shares are paid first and a missing proposer's remaining allocation, including its last-proposer rounding remainder, returns to the applying block's processing fee pool
        find_oldest_epoch_needing_payment: 0,
        fetch_reward_shares_list_for_masternode: 0,
    },
    withdrawals: DriveAbciIdentityCreditWithdrawalMethodVersions {
        build_untied_withdrawal_transactions_from_documents: 0,
        dequeue_and_build_unsigned_withdrawal_transactions: 0,
        fetch_transactions_block_inclusion_status: 0,
        pool_withdrawals_into_transactions_queue: 2, // changed in v14: pools only what also fits the Core-anchored limit
        update_broadcasted_withdrawal_statuses: 0,
        rebroadcast_expired_withdrawal_documents: 2, // changed in v14: an expired withdrawal whose payout is Core dust is marked FAILED instead of re-signed
        append_signatures_and_broadcast_withdrawal_transactions: 0,
        has_pending_withdrawal_work: 0,
        cleanup_expired_locks_of_withdrawal_amounts: 1, // changed in v14: also prunes expired entries of the credit inflows sum tree and old Core credit pool balances
        record_credit_inflows_for_withdrawals: Some(0), // new in v14: the block's credit mints recorded as an inflow for the net daily withdrawal limit
        record_total_credits_history_for_withdrawals: Some(0), // changed in v14: per-block total credits history for the day-lagged daily withdrawal limit
        scan_core_blocks_for_withdrawals: Some(0), // new in v14: Core credit pool balances for the Core-anchored withdrawal limit
        calculate_core_anchored_withdrawal_limit: Some(0), // new in v14: withdrawals also fit a stricter copy of Core's unlock limit
    },
    voting: DriveAbciVotingMethodVersions {
        keep_record_of_finished_contested_resource_vote_poll: 0,
        clean_up_after_vote_poll_end: 0,
        clean_up_after_contested_resources_vote_poll_end: 1,
        check_for_ended_vote_polls: 1, // changed in v14: a tie goes to the earliest contender; a contest without locking ignores its lock tally
        tally_votes_for_contested_document_resource_vote_poll: 0,
        award_document_to_winner: 0,
        delay_vote_poll: 0,
        run_dao_platform_events: 0,
        remove_votes_for_removed_masternodes: 0,
        tally_votes_for_yes_no_vote_poll: None,
        keep_record_of_finished_yes_no_vote_poll: None,
        clean_up_after_yes_no_vote_polls_end: None,
        on_yes_no_vote_poll_finished: None,
        evaluate_emergency_switches: None,
    },
    state_transition_processing: DriveAbciStateTransitionProcessingMethodVersions {
        process_batch: None,
        execute_event: 1, // changed: deducts what a budgeted signing key spent from its remaining budget, and charges a document batch's gas sponsor instead of its signer
        process_raw_state_transitions: 0,
        // unchanged from V9: v1 since v13 (records the balance effects of paid-INVALID /
        // unsuccessful-paid transitions)
        process_validation_result: 1,
        decode_raw_state_transitions: 1, // changed: refuses bytes left over after a raw state transition
        validate_fees_of_event: 1, // changed: refuses an expired signing key and a spend the signing key's remaining budget does not cover, and judges a sponsored document batch's fee against its gas sponsor's balance
        store_address_balances_to_recent_block_storage: Some(0),
        cleanup_recent_block_storage_address_balances: Some(0),
        // unchanged from V9: v1 since v13 (records shielded-spend transparent credits)
        record_added_balance_outputs: 1,
    },
    epoch: DriveAbciEpochMethodVersions {
        gather_epoch_info: 0,
        advance_block_schedule: None,
        block_protocol_version: 0,
        get_genesis_time: 0,
    },
    block_start: DriveAbciBlockStartMethodVersions {
        clear_drive_block_cache: 0,
        draw_pending_random_requests: None,
        decide_validator_set_rotation: None,
    },
    block_end: DriveAbciBlockEndMethodVersions {
        update_state_cache: 0,
        update_drive_cache: 0,
        validator_set_update: 2,
        should_checkpoint: Some(0),
        update_checkpoints: Some(0),
        record_shielded_pool_anchor: Some(0),
        prune_shielded_pool_anchors: Some(0),
        record_token_shielded_pool_anchors: Some(0),
        expire_documents: Some(0), // new in v14: document ttl cleanup
        store_random_requests: None,
        has_pending_random_requests: None,
        drain_expired_time_range_windows: None,
    },
    platform_state_storage: DriveAbciPlatformStateStorageMethodVersions {
        fetch_platform_state: 1, // changed: reads structure 1 records together with their masternode and validator set entries
        store_platform_state: 1, // changed: writes the base record every block and only the masternode and validator set entries that changed
    },
};
