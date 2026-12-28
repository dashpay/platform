mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Creates the queue of windows under `Misc` if it does not exist yet: the tree the
    /// removal of expired windows of `timeRange` indexes with a `ttl` reads.
    ///
    /// CONSENSUS-CRITICAL: a chain born at protocol version 16 or later calls this from
    /// `create_initial_state_structure` v5 and a chain upgrading to 16 calls it on the first
    /// block of that version, so both hold the same `Misc` tree.
    ///
    /// # Parameters
    /// - `transaction`: the transaction to write in.
    /// - `platform_version`: selects the method version; `None` before protocol version 16.
    ///
    /// # Returns
    /// `Ok(())` once the tree exists.
    pub fn insert_time_range_ttl_windows_tree(
        &self,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        match platform_version
            .drive
            .methods
            .document
            .time_range_ttl
            .insert_time_range_ttl_windows_tree
        {
            Some(0) => self.insert_time_range_ttl_windows_tree_v0(transaction, platform_version),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "insert_time_range_ttl_windows_tree".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "insert_time_range_ttl_windows_tree".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
