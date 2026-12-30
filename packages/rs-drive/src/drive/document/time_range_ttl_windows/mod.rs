//! Removal of the expired windows of `timeRange` indexes with a `ttl`, after a block's state
//! transitions (protocol version 16).
//!
//! A write that creates a tree in a window under such an index, the window itself or one
//! below it, adds an entry for the window to the queue of windows under `Misc`, keyed by the
//! time the window expires and by its grid, unless the queue holds it already:
//!
//! ```text
//! Misc / W / <expires at, u64 big endian ms> ++ <contract id> ++ <document type name> ++ 0 ++ <grid level key>
//! ```
//!
//! After each block's state transitions the platform takes the entries whose time has passed,
//! oldest first, drops the expired windows of each one's grid one tree at a time, and removes
//! the entry once nothing expired is left under its grid
//! ([`Drive::drain_due_time_range_windows`]). A block drops at most
//! `max_time_range_ttl_drops_per_block` trees and entries; the rest waits for the next
//! block.
//!
//! Nobody pays when a window is removed, so the write that creates a tree under such an
//! index, or an entry of the queue, prepays its removal
//! ([`Drive::add_time_range_ttl_write_operations`], `FeeTimeRangeTtlVersion`).
//!
//! Protocol versions 14 and 15 keep no queue: there, every write into such an index first
//! drops expired windows itself (`time_range_ttl`).
//!
//! [`Drive::drain_due_time_range_windows`]: crate::drive::Drive::drain_due_time_range_windows
//! [`Drive::add_time_range_ttl_write_operations`]: crate::drive::Drive

#[cfg(feature = "server")]
mod add_time_range_ttl_write_operations;
#[cfg(feature = "server")]
mod clean_up_dropped_trees;
/// How much a document can leave behind that expires
#[cfg(feature = "server")]
pub mod created_trees;
#[cfg(feature = "server")]
mod drain_due_time_range_windows;
#[cfg(all(test, feature = "server"))]
mod fixtures;
#[cfg(feature = "server")]
mod insert_time_range_ttl_windows_tree;
/// Paths and keys of the queue of windows
pub mod paths;
#[cfg(all(test, feature = "server"))]
mod shared_window_tests;
#[cfg(all(test, feature = "server"))]
mod tests;

#[cfg(feature = "server")]
pub use clean_up_dropped_trees::CleanedUpTrees;
#[cfg(feature = "server")]
pub(crate) use clean_up_dropped_trees::DroppedTrees;
#[cfg(feature = "server")]
pub use drain_due_time_range_windows::DrainedTimeRangeWindows;

#[cfg(all(test, feature = "server"))]
impl crate::drive::Drive {
    /// What the end of a block at `time_ms` does to expired windows, for a test that models
    /// a block as one write: nothing at a protocol version whose writes remove them.
    pub(crate) fn end_block_for_expired_time_range_windows(
        &self,
        time_ms: u64,
        transaction: grovedb::TransactionArg,
        platform_version: &dpp::version::PlatformVersion,
    ) {
        if let Some(limit) = platform_version
            .system_limits
            .max_time_range_ttl_drops_per_block
        {
            self.drain_due_time_range_windows(
                &dpp::block::block_info::BlockInfo {
                    time_ms,
                    ..Default::default()
                },
                limit,
                transaction,
                platform_version,
            )
            .expect("the block end removes expired windows");
        }
    }
}
