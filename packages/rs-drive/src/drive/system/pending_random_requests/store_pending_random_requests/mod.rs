mod v0;

use crate::drive::system::pending_random_requests::PendingRandomRequests;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Stores what a block asks its random beacon for, which the next block draws. The write is
    /// applied at once.
    ///
    /// # Parameters
    /// - `requests`: the requests of the block.
    /// - `transaction`: the transaction to work in; in a block, the block's transaction.
    /// - `platform_version`: selects the method version; `None` before protocol version 17.
    ///
    /// # Returns
    /// `Ok(())` once the requests are written, `CorruptedCodeExecution` when earlier ones are
    /// still stored: each block draws those of the block before it first.
    pub fn store_pending_random_requests(
        &self,
        requests: &PendingRandomRequests,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        match platform_version
            .drive
            .methods
            .platform_system
            .store_pending_random_requests
        {
            Some(0) => {
                self.store_pending_random_requests_v0(requests, transaction, platform_version)
            }
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "store_pending_random_requests".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "store_pending_random_requests".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
