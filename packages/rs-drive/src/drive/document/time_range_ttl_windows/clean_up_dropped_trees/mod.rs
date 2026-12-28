//! What is left to do in the storage once a block that dropped trees is committed.

mod v0;
mod v1;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::query::GroveError;
use grovedb::PendingPrefixDropsReport;
use platform_version::version::PlatformVersion;
use std::sync::atomic::AtomicU64;

/// How many trees this node dropped lately. It differs between nodes, and after a restart it starts
/// from nothing, so no block may depend on it.
#[derive(Debug, Default)]
pub(crate) struct DroppedTrees {
    /// Those of the block that ran last.
    pub(super) in_last_run: AtomicU64,
    /// Those whose storage was cleaned up since RocksDB's memtables were last written to disk.
    pub(super) in_memtable: AtomicU64,
}

/// What became of the storage of dropped trees.
#[derive(Debug, Default)]
pub struct CleanedUpTrees {
    /// What GroveDB says of the records that dropped trees leave behind.
    pub report: PendingPrefixDropsReport,
    /// Whether GroveDB was flushed before, and how that went.
    pub flush: Option<Result<(), GroveError>>,
}

impl Drive {
    /// Frees the storage of the trees that committed blocks dropped. This is no part of any block: it
    /// changes no state root and no proof, and what fails is done after the next block, or when the
    /// node starts.
    ///
    /// To be called after a block is committed, outside any transaction.
    pub fn clean_up_dropped_trees(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<CleanedUpTrees, Error> {
        let methods = &platform_version.drive.methods.document.time_range_ttl;
        match methods.clean_up_dropped_trees {
            0 => self.clean_up_dropped_trees_v0(platform_version),
            1 => self.clean_up_dropped_trees_v1(|| self.grove.flush(), platform_version),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "clean_up_dropped_trees".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}
