mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Removes the stored random requests, once they are drawn. The write is applied at once.
    ///
    /// # Parameters
    /// - `transaction`: the transaction to work in; in a block, the block's transaction.
    /// - `platform_version`: selects the method version; `None` before protocol version 17.
    ///
    /// # Returns
    /// `Ok(())` once the requests are removed.
    pub fn delete_pending_random_requests(
        &self,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        match platform_version
            .drive
            .methods
            .platform_system
            .delete_pending_random_requests
        {
            Some(0) => self.delete_pending_random_requests_v0(transaction, platform_version),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "delete_pending_random_requests".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "delete_pending_random_requests".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
