mod v0;

use crate::drive::system::block_schedule::BlockMarks;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Writes the marks of blocks by time, in place of those before.
    ///
    /// # Parameters
    /// - `marks`: the marks.
    /// - `transaction`: the block's transaction.
    /// - `platform_version`: the platform version.
    pub fn store_block_marks(
        &self,
        marks: &BlockMarks,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        match platform_version
            .drive
            .methods
            .platform_system
            .store_block_marks
        {
            Some(0) => self.store_block_marks_v0(marks, transaction, platform_version),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "store_block_marks".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "store_block_marks".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
