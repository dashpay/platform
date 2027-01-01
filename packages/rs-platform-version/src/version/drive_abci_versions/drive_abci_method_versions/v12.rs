use super::v11::DRIVE_ABCI_METHOD_VERSIONS_V11;
use super::{
    DriveAbciBlockEndMethodVersions, DriveAbciBlockFeeProcessingMethodVersions,
    DriveAbciCoreBasedUpdatesMethodVersions, DriveAbciEngineMethodVersions,
    DriveAbciFeePoolInwardsDistributionMethodVersions,
    DriveAbciFeePoolOutwardsDistributionMethodVersions,
    DriveAbciIdentityCreditWithdrawalMethodVersions,
    DriveAbciMasternodeIdentitiesUpdatesMethodVersions, DriveAbciMethodVersions,
    DriveAbciStateTransitionProcessingMethodVersions, DriveAbciVotingMethodVersions,
};

/// Drive ABCI method versions 12, introduced in protocol version 16 with the emergency
/// switches. Differs from v11 in:
///
/// - InitChain and consensus updates install the full parameter commitment. CheckTx,
///   proposal execution and raw transition processing accept separated witnesses.
/// - Block fees include the archive pool. Epoch changes check the horizon before spreading
///   either pool, recycle skipped archive shares and pay proposers with wide products.
/// - `state_transition_processing.process_batch` (`Some(0)`) executes multi-item V1
///   batches atomically, in wire order.
/// - `state_transition_processing.validate_fees_of_event` (2) and `execute_event` (3)
///   check and collect the archive fee from the gas payer. Generation 2 also settles whether
///   a gas sponsor holds the document action fees it owes before it estimates the writes that
///   would charge them, as it does for the signer: a fee the sponsor does not hold, which may
///   be one no pot can take, is a refusal for the sponsor's balance, or the signer's turn to
///   pay, where it used to be an internal error out of the estimate (protocol v16 note 61).
/// - `state_transition_processing.decode_raw_state_transitions` 2 checks contract creates and
///   updates against their own wire limit before decoding.
/// - `voting.evaluate_emergency_switches`, `Some(0)` rather than `None`: once per block, before
///   the block's withdrawal steps and state transitions, every emergency switch is advanced
///   from the share of the evonodes that flipped it.
/// - the three withdrawal steps that move a withdrawal towards Dash Core,
///   `withdrawals.rebroadcast_expired_withdrawal_documents` (3 rather than 2),
///   `withdrawals.dequeue_and_build_unsigned_withdrawal_transactions` (1 rather than 0) and
///   `withdrawals.pool_withdrawals_into_transactions_queue` (3 rather than 2): each does
///   nothing in a block where the `StopTransfersToCore` switch is paused or off, and what its
///   previous generation does otherwise, except for what follows. Queued and pooled withdrawals
///   stay where they are and resume when the pause ends.
/// - `withdrawals.pool_withdrawals_into_transactions_queue` 3 also passes over a queued
///   withdrawal that does not fit what the withdrawal limits have left and pools the ones
///   behind it, among the first `withdrawal_pooling_candidates_per_block_limit` it reads,
///   where version 2 stops at the first that does not fit: protocol version 16 lets a
///   withdrawal be larger than the Core-anchored limit of a small credit pool ever gets.
/// - `block_end.drain_expired_time_range_windows` `Some(0)` removes the expired windows of
///   `timeRange` indexes that declare a `ttl` after a block's state transitions and its
///   expired documents, within `max_time_range_ttl_drops_per_block` (protocol v16 note 58).
///   `None` before, where the writes that follow remove them.
/// - `update_masternode_list` 3 and the step of it that changed, `update_state_masternode_list` 3,
///   keep the kind of each payout in the identity diff.
/// - `create_owner_identity` 3 accepts a single script payout, including a sole list entry.
/// - `create_operator_identity` 1 keeps the kind of the operator payout.
/// - `get_owner_identity_withdrawal_key` 1 builds a TRANSFER key of the payout's kind.
/// - `get_operator_identity_keys` 1 does the same for an operator.
/// - `update_masternode_identities` 2 reconciles scalar and list payouts alike.
/// - `update_operator_identity` 2 distinguishes same-hash payouts of different kinds.
/// - `reconcile_payout_keys` Some(0) matches TRANSFER keys by type and data.
pub const DRIVE_ABCI_METHOD_VERSIONS_V12: DriveAbciMethodVersions = DriveAbciMethodVersions {
    core_based_updates: DriveAbciCoreBasedUpdatesMethodVersions {
        update_masternode_list: 3,
        update_state_masternode_list: 3,
        masternode_updates: DriveAbciMasternodeIdentitiesUpdatesMethodVersions {
            get_operator_identity_keys: 1,
            get_owner_identity_withdrawal_key: 1,
            create_operator_identity: 1,
            create_owner_identity: 3,
            update_masternode_identities: 2,
            update_operator_identity: 2,
            reconcile_payout_keys: Some(0),
            ..DRIVE_ABCI_METHOD_VERSIONS_V11
                .core_based_updates
                .masternode_updates
        },
        ..DRIVE_ABCI_METHOD_VERSIONS_V11.core_based_updates
    },
    engine: DriveAbciEngineMethodVersions {
        init_chain: 1,
        check_tx: 1,
        run_block_proposal: 1,
        consensus_params_update: 3,
        ..DRIVE_ABCI_METHOD_VERSIONS_V11.engine
    },
    block_fee_processing: DriveAbciBlockFeeProcessingMethodVersions {
        add_process_epoch_change_operations: 1,
        ..DRIVE_ABCI_METHOD_VERSIONS_V11.block_fee_processing
    },
    fee_pool_inwards_distribution: DriveAbciFeePoolInwardsDistributionMethodVersions {
        add_distribute_block_fees_into_pools_operations: 2,
        add_distribute_archive_fee_to_epochs_operations: Some(0),
        ..DRIVE_ABCI_METHOD_VERSIONS_V11.fee_pool_inwards_distribution
    },
    fee_pool_outwards_distribution: DriveAbciFeePoolOutwardsDistributionMethodVersions {
        add_distribute_fees_from_oldest_unpaid_epoch_pool_to_proposers_operations: 2,
        add_epoch_pool_to_proposers_payout_operations: 2,
        ..DRIVE_ABCI_METHOD_VERSIONS_V11.fee_pool_outwards_distribution
    },
    state_transition_processing: DriveAbciStateTransitionProcessingMethodVersions {
        process_batch: Some(0),
        process_raw_state_transitions: 1,
        decode_raw_state_transitions: 2,
        validate_fees_of_event: 2,
        execute_event: 3,
        ..DRIVE_ABCI_METHOD_VERSIONS_V11.state_transition_processing
    },
    voting: DriveAbciVotingMethodVersions {
        evaluate_emergency_switches: Some(0),
        ..DRIVE_ABCI_METHOD_VERSIONS_V11.voting
    },
    block_end: DriveAbciBlockEndMethodVersions {
        drain_expired_time_range_windows: Some(0),
        ..DRIVE_ABCI_METHOD_VERSIONS_V11.block_end
    },
    withdrawals: DriveAbciIdentityCreditWithdrawalMethodVersions {
        rebroadcast_expired_withdrawal_documents: 3,
        dequeue_and_build_unsigned_withdrawal_transactions: 1,
        pool_withdrawals_into_transactions_queue: 3,
        ..DRIVE_ABCI_METHOD_VERSIONS_V11.withdrawals
    },
    ..DRIVE_ABCI_METHOD_VERSIONS_V11
};
