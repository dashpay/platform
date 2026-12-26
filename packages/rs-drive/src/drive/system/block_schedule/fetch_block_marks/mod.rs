mod v0;

use crate::drive::system::block_schedule::BlockMarks;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Reads the marks of blocks by time.
    ///
    /// # Parameters
    /// - `transaction`: the transaction to read in; in a block, the block's transaction.
    /// - `platform_version`: the platform version.
    ///
    /// # Returns
    /// The marks, or `None` before a block wrote one.
    pub fn fetch_block_marks(
        &self,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Option<BlockMarks>, Error> {
        match platform_version
            .drive
            .methods
            .platform_system
            .fetch_block_marks
        {
            Some(0) => self.fetch_block_marks_v0(transaction, platform_version),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "fetch_block_marks".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "fetch_block_marks".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
