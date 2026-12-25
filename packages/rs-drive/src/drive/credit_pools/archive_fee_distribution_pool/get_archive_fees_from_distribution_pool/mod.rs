mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::fee::Credits;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Reads the aggregate archive fees awaiting distribution.
    ///
    /// # Parameters
    ///
    /// The transaction and active platform version.
    ///
    /// # Returns
    ///
    /// The aggregate in credits. A missing pool is corrupted state.
    pub fn get_archive_fees_from_distribution_pool(
        &self,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, Error> {
        match platform_version
            .drive
            .methods
            .credit_pools
            .archive_fee_distribution_pool
            .get_archive_fees_from_distribution_pool
        {
            Some(0) => {
                self.get_archive_fees_from_distribution_pool_v0(transaction, platform_version)
            }
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "get_archive_fees_from_distribution_pool".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "get_archive_fees_from_distribution_pool".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
