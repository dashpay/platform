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

// Introduced in Protocol version 11 (3.0.0) for checkpoints.
//
// The shielded-pool block-processing methods (`record_shielded_pool_anchor`,
// `prune_shielded_pool_anchors`) are deliberately `None` here: they read the
// shielded credit pool subtree `[ShieldedBalances (52), "M"]`, which is only
// created from protocol v12 onward. Activating them on a v11 state opens a
// subtree that does not exist and panics consensus with
// "path parent layer not found: could not get key 4d for parent [52]".
// The shielded activation lives in DRIVE_ABCI_METHOD_VERSIONS_V8 (protocol v12).
pub const DRIVE_ABCI_METHOD_VERSIONS_V7: DriveAbciMethodVersions = DriveAbciMethodVersions {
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
        update_masternode_list: 0,
        update_state_masternode_list: 0,
        update_quorum_info: 0,
        masternode_updates: DriveAbciMasternodeIdentitiesUpdatesMethodVersions {
            get_voter_identity_key: 0,
            get_operator_identity_keys: 0,
            get_owner_identity_withdrawal_key: 0,
            get_owner_identity_owner_key: 0,
            get_voter_identifier_from_masternode_list_item: 0,
            get_operator_identifier_from_masternode_list_item: 0,
            create_operator_identity: 0,
            create_owner_identity: 1,
            create_voter_identity: 0,
            disable_identity_keys: 0,
            update_masternode_identities: 0,
            update_operator_identity: 0,
            reconcile_payout_keys: None,
            update_owner_withdrawal_address: 1,
            update_voter_identity: 0,
        },
    },
    protocol_upgrade: DriveAbciProtocolUpgradeMethodVersions {
        check_for_desired_protocol_upgrade: 1,
        upgrade_protocol_version_on_epoch_change: 0,
        perform_events_on_first_block_of_protocol_change: Some(0),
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
        add_distribute_block_fees_into_pools_operations: 0,
        add_distribute_archive_fee_to_epochs_operations: None,
        add_distribute_storage_fee_to_epochs_operations: 0,
    },
    fee_pool_outwards_distribution: DriveAbciFeePoolOutwardsDistributionMethodVersions {
        add_distribute_fees_from_oldest_unpaid_epoch_pool_to_proposers_operations: 1,
        add_epoch_pool_to_proposers_payout_operations: 0,
        find_oldest_epoch_needing_payment: 0,
        fetch_reward_shares_list_for_masternode: 0,
    },
    withdrawals: DriveAbciIdentityCreditWithdrawalMethodVersions {
        build_untied_withdrawal_transactions_from_documents: 0,
        dequeue_and_build_unsigned_withdrawal_transactions: 0,
        fetch_transactions_block_inclusion_status: 0,
        pool_withdrawals_into_transactions_queue: 1,
        update_broadcasted_withdrawal_statuses: 0,
        rebroadcast_expired_withdrawal_documents: 1,
        append_signatures_and_broadcast_withdrawal_transactions: 0,
        has_pending_withdrawal_work: 0,
        cleanup_expired_locks_of_withdrawal_amounts: 0,
        record_credit_inflows_for_withdrawals: None,
        record_total_credits_history_for_withdrawals: None,
        scan_core_blocks_for_withdrawals: None,
        calculate_core_anchored_withdrawal_limit: None,
    },
    voting: DriveAbciVotingMethodVersions {
        keep_record_of_finished_contested_resource_vote_poll: 0,
        clean_up_after_vote_poll_end: 0,
        clean_up_after_contested_resources_vote_poll_end: 1,
        check_for_ended_vote_polls: 0,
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
        execute_event: 0,
        process_raw_state_transitions: 0,
        process_validation_result: 0,
        decode_raw_state_transitions: 0,
        validate_fees_of_event: 0,
        store_address_balances_to_recent_block_storage: Some(0), // changed
        cleanup_recent_block_storage_address_balances: Some(0), // cleanup enabled when store is enabled
        record_added_balance_outputs: 0,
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
        // Shielded-pool anchor methods gated to v12 (DRIVE_ABCI_METHOD_VERSIONS_V8);
        // the `[52, "M"]` subtree they read does not exist on v11.
        record_shielded_pool_anchor: None,
        prune_shielded_pool_anchors: None,
        record_token_shielded_pool_anchors: None,
        expire_documents: None,
        store_random_requests: None,
        has_pending_random_requests: None,
        drain_expired_time_range_windows: None,
    },
    platform_state_storage: DriveAbciPlatformStateStorageMethodVersions {
        fetch_platform_state: 0,
        store_platform_state: 0,
    },
};
