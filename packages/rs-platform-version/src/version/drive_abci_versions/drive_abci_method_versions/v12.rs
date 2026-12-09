use super::v11::DRIVE_ABCI_METHOD_VERSIONS_V11;
use super::{
    DriveAbciCoreBasedUpdatesMethodVersions, DriveAbciFeePoolOutwardsDistributionMethodVersions,
    DriveAbciIdentityCreditWithdrawalMethodVersions,
    DriveAbciMasternodeIdentitiesUpdatesMethodVersions, DriveAbciMethodVersions,
    DriveAbciVotingMethodVersions,
};

/// Drive ABCI method versions 12, introduced in protocol version 16 with the emergency
/// switches. Differs from v11 in:
///
/// - `voting.evaluate_emergency_switches`, `Some(0)` rather than `None`: once per block, before
///   the block's withdrawal steps and state transitions, every emergency switch is advanced
///   from the share of the evonodes that flipped it.
/// - the three withdrawal steps that move a withdrawal towards Dash Core,
///   `withdrawals.rebroadcast_expired_withdrawal_documents` (3 rather than 2),
///   `withdrawals.dequeue_and_build_unsigned_withdrawal_transactions` (1 rather than 0) and
///   `withdrawals.pool_withdrawals_into_transactions_queue` (3 rather than 2): each does
///   nothing in a block where the `StopTransfersToCore` switch is paused or off, and what its
///   previous generation does otherwise. Queued and pooled withdrawals stay where they are and
///   resume when the pause ends.
pub const DRIVE_ABCI_METHOD_VERSIONS_V12: DriveAbciMethodVersions = DriveAbciMethodVersions {
    core_based_updates: DriveAbciCoreBasedUpdatesMethodVersions {
        masternode_updates: DriveAbciMasternodeIdentitiesUpdatesMethodVersions {
            create_owner_identity: 3,
            update_masternode_identities: 2,
            ..DRIVE_ABCI_METHOD_VERSIONS_V11
                .core_based_updates
                .masternode_updates
        },
        ..DRIVE_ABCI_METHOD_VERSIONS_V11.core_based_updates
    },
    fee_pool_outwards_distribution: DriveAbciFeePoolOutwardsDistributionMethodVersions {
        add_epoch_pool_to_proposers_payout_operations: 2,
        ..DRIVE_ABCI_METHOD_VERSIONS_V11.fee_pool_outwards_distribution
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
