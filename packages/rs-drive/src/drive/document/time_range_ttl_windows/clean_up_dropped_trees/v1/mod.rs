//! Generation 1, protocol version 18: writes RocksDB's memtables to disk before the clean-up takes
//! much longer than that.
//!
//! For each tree GroveDB deletes ranges of keys and looks at the state again. RocksDB then goes through
//! all ranges in the memtable, so the time grows with the trees to clean up times those that were
//! cleaned up before.

use super::CleanedUpTrees;
use crate::drive::Drive;
use crate::error::Error;
use crate::query::GroveError;
use platform_version::version::PlatformVersion;
use std::sync::atomic::Ordering;

/// So many trees to clean up, times those in the memtable, take about as long as a flush. Measured on 4
/// cores at 2.6 GHz with 8 GB: 0.24 microseconds for each such pair, and 50 to 80 milliseconds for a
/// flush.
const MOST_PAIRS: u64 = 300_000;

impl Drive {
    pub(in crate::drive::document::time_range_ttl_windows) fn clean_up_dropped_trees_v1(
        &self,
        flush: impl FnOnce() -> Result<(), GroveError>,
        platform_version: &PlatformVersion,
    ) -> Result<CleanedUpTrees, Error> {
        let dropped = &self.dropped_trees;
        let before = dropped.in_memtable.load(Ordering::Relaxed);
        let pairs = dropped
            .in_last_run
            .swap(0, Ordering::Relaxed)
            .saturating_mul(before);
        let flush = (pairs > MOST_PAIRS).then(flush);
        let before = match &flush {
            Some(Ok(())) => 0,
            Some(Err(_)) | None => before,
        };
        let cleaned = self.clean_up_dropped_trees_v0(platform_version)?;
        let now = before.saturating_add(cleaned.report.reclaimed_records);
        dropped.in_memtable.store(now, Ordering::Relaxed);
        Ok(CleanedUpTrees { flush, ..cleaned })
    }
}
