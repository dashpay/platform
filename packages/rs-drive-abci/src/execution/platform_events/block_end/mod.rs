/// Updating the state cache happens as the final part of block finalization
pub(in crate::execution) mod update_state_cache;
/// Validator set update
pub(in crate::execution) mod validator_set_update;

/// Updating the drive cache happens as the final part of block finalization
pub(in crate::execution) mod update_drive_cache;

/// Determines whether a checkpoint should be created
pub(in crate::execution) mod should_checkpoint;

/// Updates checkpoints (legacy - calls should_checkpoint then creates checkpoint)
pub(in crate::execution) mod update_checkpoints;

/// Deletes documents whose time to live has passed, after the block's state transitions
pub(in crate::execution) mod expire_documents;

/// Stores what a block asks its random seed for, which the next block draws
pub(in crate::execution) mod store_random_requests;

/// Removes the expired windows of time range indexes with a time to live, after the block's
/// state transitions
pub(in crate::execution) mod drain_expired_time_range_windows;
/// Whether the last block asked its random seed for anything
pub(crate) mod has_pending_random_requests;

/// Creates a GroveDB checkpoint (called after transaction commit)
pub(crate) mod create_grovedb_checkpoint;
