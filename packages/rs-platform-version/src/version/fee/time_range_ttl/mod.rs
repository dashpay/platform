use bincode::{Decode, Encode};

pub mod v1;

/// Fees of `timeRange` indexes that declare a `ttl`, read from protocol version 16.
///
/// The platform removes the windows of such an index once they expire, after each block's
/// state transitions, one tree at a time: every tree under a window, the window itself, and
/// the window's entry in the queue the removal reads. Nobody is there to pay when that
/// happens, so the write that creates a tree or a queue entry prepays its removal as
/// processing: `cleanup_processing_cost_per_tree`, plus
/// `cleanup_processing_cost_per_tree_path_level` for every tree on the path from the root of
/// the state to the tree it is created in, plus `cleanup_processing_cost_per_ranking` for
/// every ranking its removal rewrites. A write into trees that already exist creates none and
/// prepays nothing.
///
/// What a removal costs also grows with how many entries the tree it is removed from holds
/// by then, which nobody knows when the tree is created, and with the length of their
/// values. The schedule is one flat price sized for a large window, a million groups of
/// 32 byte values, so a write into a small window prepays more than its removal costs. It is
/// a price, not a bound on the work, which the limit of removals per block bounds
/// (`max_time_range_ttl_drops_per_block`).
///
/// Every earlier schedule carries the same group; it is unread there, where expired windows
/// are removed inside the writes that follow and nobody is charged for it.
#[derive(Clone, Debug, Encode, Decode, Default, PartialEq, Eq)]
pub struct FeeTimeRangeTtlVersion {
    /// Prepaid processing of the removal of one tree under a `timeRange` index with a `ttl`,
    /// or of one entry of the queue of windows, charged once when a write creates it.
    pub cleanup_processing_cost_per_tree: u64,
    /// Prepaid processing per tree on the path to the tree the created one is in: a removal
    /// rehashes each of them.
    pub cleanup_processing_cost_per_tree_path_level: u64,
    /// Prepaid processing per ranking the removal rewrites. A `ranked` index keeps its groups
    /// ordered by an aggregate, in an ordering for each aggregate it ranks by, and the
    /// removal of a group or of any tree under it changes the group's row in every one of
    /// them. So a tree is charged this once for each ranking of each ranked property on its
    /// path.
    pub cleanup_processing_cost_per_ranking: u64,
}
