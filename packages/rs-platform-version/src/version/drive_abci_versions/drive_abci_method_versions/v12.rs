use super::v11::DRIVE_ABCI_METHOD_VERSIONS_V11;
use super::{
    DriveAbciBlockFeeProcessingMethodVersions, DriveAbciFeePoolInwardsDistributionMethodVersions,
    DriveAbciFeePoolOutwardsDistributionMethodVersions,
    DriveAbciIdentityCreditWithdrawalMethodVersions, DriveAbciMethodVersions,
    DriveAbciStateTransitionProcessingMethodVersions, DriveAbciVotingMethodVersions,
};

/// Drive ABCI method versions 12, introduced in protocol version 16 with the emergency
/// switches. Differs from v11 in:
///
/// - Block fees include the archive pool. Epoch changes check the horizon before spreading
///   either pool, recycle skipped archive shares and pay proposers with wide products.
/// - `state_transition_processing.validate_fees_of_event` (2) and `execute_event` (3)
///   check and collect the archive fee from the gas payer when the schedule enables it.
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
pub const DRIVE_ABCI_METHOD_VERSIONS_V12: DriveAbciMethodVersions = DriveAbciMethodVersions {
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
        decode_raw_state_transitions: 2,
        validate_fees_of_event: 2,
        execute_event: 3,
        ..DRIVE_ABCI_METHOD_VERSIONS_V11.state_transition_processing
    },
    voting: DriveAbciVotingMethodVersions {
        evaluate_emergency_switches: Some(0),
        ..DRIVE_ABCI_METHOD_VERSIONS_V11.voting
    },
    withdrawals: DriveAbciIdentityCreditWithdrawalMethodVersions {
        rebroadcast_expired_withdrawal_documents: 3,
        dequeue_and_build_unsigned_withdrawal_transactions: 1,
        pool_withdrawals_into_transactions_queue: 3,
        ..DRIVE_ABCI_METHOD_VERSIONS_V11.withdrawals
    },
    ..DRIVE_ABCI_METHOD_VERSIONS_V11
};
