mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::block::epoch::Epoch;
use dpp::fee::Credits;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Reads the archive share assigned to an epoch.
    ///
    /// # Parameters
    ///
    /// The epoch, transaction and active platform version.
    ///
    /// # Returns
    ///
    /// The share in credits, or zero when no share is stored.
    pub fn get_epoch_archive_credits_for_distribution(
        &self,
        epoch: &Epoch,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, Error> {
        match platform_version
            .drive
            .methods
            .credit_pools
            .epochs
            .get_epoch_archive_credits_for_distribution
        {
            Some(0) => self.get_epoch_archive_credits_for_distribution_v0(
                epoch,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "get_epoch_archive_credits_for_distribution".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "get_epoch_archive_credits_for_distribution".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
