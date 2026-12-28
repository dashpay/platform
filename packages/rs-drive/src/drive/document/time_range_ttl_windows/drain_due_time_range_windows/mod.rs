mod v0;
mod v1;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::block::block_info::BlockInfo;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;
use std::sync::atomic::Ordering;

/// What one run of [`Drive::drain_due_time_range_windows`] removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DrainedTimeRangeWindows {
    /// Trees dropped from expired windows, the windows themselves included
    pub dropped_trees: u32,
    /// Entries removed from the queue of windows whose grid holds nothing expired any more
    pub removed_entries: u32,
    /// Entries removed without a grid to look at: their contract, document type or grid is
    /// gone, or declares no time to live
    pub orphaned_entries: u32,
}

impl Drive {
    /// Removes expired windows of `timeRange` indexes that declare a `ttl`: takes the entries
    /// of the queue of windows whose time has passed at `block_info`'s time, oldest first,
    /// and for each drops the expired windows of its grid, deepest trees first. An entry is removed once nothing expired is left under its grid. Each tree
    /// dropped and each entry removed counts 1 against `max_operations`; when it is spent
    /// the run stops, and the entry it stopped in stays for the next run.
    ///
    /// Nobody is billed: every tree and entry prepaid its removal when a write created it.
    ///
    /// # Parameters
    /// - `block_info`: the block being processed; its time decides what has expired.
    /// - `max_operations`: the most trees dropped and entries taken up. Generation 1 takes
    ///   more when the oldest window is late.
    /// - `transaction`: the block's transaction.
    /// - `platform_version`: selects the method version; `None` before protocol version 16.
    ///
    /// # Returns
    /// What was removed.
    pub fn drain_due_time_range_windows(
        &self,
        block_info: &BlockInfo,
        max_operations: u16,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<DrainedTimeRangeWindows, Error> {
        let drained = match platform_version
            .drive
            .methods
            .document
            .time_range_ttl
            .drain_due_time_range_windows
        {
            Some(0) => self.drain_due_time_range_windows_v0(
                block_info,
                max_operations,
                transaction,
                platform_version,
            ),
            Some(1) => self.drain_due_time_range_windows_v1(
                block_info,
                max_operations,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "drain_due_time_range_windows".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "drain_due_time_range_windows".to_string(),
                known_versions: vec![0, 1],
            })),
        }?;
        let in_last_run = &self.dropped_trees.in_last_run;
        in_last_run.store(drained.dropped_trees.into(), Ordering::Relaxed);
        Ok(drained)
    }
}
