use super::v12::DRIVE_ABCI_METHOD_VERSIONS_V12;
use super::{
    DriveAbciBlockEndMethodVersions, DriveAbciEngineMethodVersions, DriveAbciEpochMethodVersions,
    DriveAbciIdentityCreditWithdrawalMethodVersions, DriveAbciMethodVersions,
};

/// Drive ABCI method versions 13, introduced in protocol version 18, whose blocks are ordered
/// before they run. What holds for a block is settled three heights below it. Differs from v12 in:
///
/// - `epoch.gather_epoch_info` 1: the epoch of a block follows from the time of the block three
///   heights below, so that it is known when the block is ordered. The protocol version changes
///   with the first block of an epoch as before, and so three blocks later than by the time.
/// - `epoch.advance_block_schedule` `Some(0)`: every block settles the validators, consensus
///   parameters and protocol version of the block three heights above, in the state.
/// - `epoch.block_protocol_version` 1: a block runs at the version that was settled for it.
/// - `block_end.validator_set_update` 3: the validators are those of the schedule. A quorum's list
///   is fixed for its term, with its banned members, who vote and do not propose. A term lasts an
///   hour or more, until each proposer had its turns.
/// - `block_end.prune_shielded_pool_anchors` `Some(1)`: the anchors are looked at in each block that
///   changes the pool, not every 100 blocks.
/// - `withdrawals.pool_withdrawals_into_transactions_queue` 4 and
///   `rebroadcast_expired_withdrawal_documents` 4: only the first block of each 6 seconds does it.
/// - `engine.consensus_params_update` 4: the parameters are those of the schedule.
/// - `engine.order_rules` `Some(0)`: validators judge the order of a block before it runs.
pub const DRIVE_ABCI_METHOD_VERSIONS_V13: DriveAbciMethodVersions = DriveAbciMethodVersions {
    engine: DriveAbciEngineMethodVersions {
        consensus_params_update: 4,
        order_rules: Some(0),
        ..DRIVE_ABCI_METHOD_VERSIONS_V12.engine
    },
    epoch: DriveAbciEpochMethodVersions {
        gather_epoch_info: 1,
        advance_block_schedule: Some(0),
        block_protocol_version: 1,
        ..DRIVE_ABCI_METHOD_VERSIONS_V12.epoch
    },
    block_end: DriveAbciBlockEndMethodVersions {
        validator_set_update: 3,
        prune_shielded_pool_anchors: Some(1),
        ..DRIVE_ABCI_METHOD_VERSIONS_V12.block_end
    },
    withdrawals: DriveAbciIdentityCreditWithdrawalMethodVersions {
        pool_withdrawals_into_transactions_queue: 4,
        rebroadcast_expired_withdrawal_documents: 4,
        ..DRIVE_ABCI_METHOD_VERSIONS_V12.withdrawals
    },
    ..DRIVE_ABCI_METHOD_VERSIONS_V12
};
