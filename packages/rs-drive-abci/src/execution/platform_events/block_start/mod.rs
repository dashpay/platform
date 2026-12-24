/// Clearing the drive cache should happen when a new block is going to be run
pub(in crate::execution) mod clear_drive_block_cache;

/// Drawing what the last block asked its random beacon for should happen before a block changes
/// anything
pub(in crate::execution) mod draw_pending_random_requests;

/// Deciding which quorum the next block runs under should happen once the masternode list and the
/// quorums are up to date, before the state transitions
pub(in crate::execution) mod decide_validator_set_rotation;
