mod v0;

use crate::drive::system::block_schedule::BlockSchedule;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Reads what the last blocks settle for the next ones.
    ///
    /// # Parameters
    /// - `transaction`: the transaction to read in; in a block, the block's transaction.
    /// - `platform_version`: the platform version.
    ///
    /// # Returns
    /// The schedule, or `None` before a block wrote one.
    pub fn fetch_block_schedule(
        &self,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Option<BlockSchedule>, Error> {
        match platform_version
            .drive
            .methods
            .platform_system
            .fetch_block_schedule
        {
            Some(0) => self.fetch_block_schedule_v0(transaction, platform_version),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "fetch_block_schedule".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "fetch_block_schedule".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
