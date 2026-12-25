mod v0;

use crate::drive::system::block_schedule::BlockSchedule;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Writes what a block settles for the next ones, in place of what the block before it wrote.
    ///
    /// # Parameters
    /// - `schedule`: the schedule.
    /// - `transaction`: the block's transaction.
    /// - `platform_version`: the platform version.
    pub fn store_block_schedule(
        &self,
        schedule: &BlockSchedule,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        match platform_version
            .drive
            .methods
            .platform_system
            .store_block_schedule
        {
            Some(0) => self.store_block_schedule_v0(schedule, transaction, platform_version),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "store_block_schedule".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "store_block_schedule".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
