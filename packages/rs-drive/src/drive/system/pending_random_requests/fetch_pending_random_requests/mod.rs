mod v0;

use crate::drive::system::pending_random_requests::PendingRandomRequests;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Fetches what the last block asked its random beacon for.
    ///
    /// # Parameters
    /// - `transaction`: the transaction to work in; in a block, the block's transaction.
    /// - `platform_version`: selects the method version; `None` before protocol version 17.
    ///
    /// # Returns
    /// The requests, or `None` when the last block asked for nothing or they are drawn.
    pub fn fetch_pending_random_requests(
        &self,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Option<PendingRandomRequests>, Error> {
        match platform_version
            .drive
            .methods
            .platform_system
            .fetch_pending_random_requests
        {
            Some(0) => self.fetch_pending_random_requests_v0(transaction, platform_version),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "fetch_pending_random_requests".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "fetch_pending_random_requests".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
