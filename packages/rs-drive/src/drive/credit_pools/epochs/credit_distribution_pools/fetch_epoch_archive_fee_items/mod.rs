mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::block::epoch::EpochIndex;
use dpp::fee::Credits;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;
use std::collections::BTreeMap;

impl Drive {
    /// Reads the archive shares present in an inclusive epoch range.
    ///
    /// # Parameters
    ///
    /// The first and last epoch indices, transaction and active platform version.
    ///
    /// # Returns
    ///
    /// Balances keyed by epoch index, omitting epochs without a stored share.
    pub fn fetch_epoch_archive_fee_items(
        &self,
        min_epoch: EpochIndex,
        max_epoch: EpochIndex,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<BTreeMap<EpochIndex, Credits>, Error> {
        match platform_version
            .drive
            .methods
            .credit_pools
            .epochs
            .fetch_epoch_archive_fee_items
        {
            Some(0) => self.fetch_epoch_archive_fee_items_v0(
                min_epoch,
                max_epoch,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "fetch_epoch_archive_fee_items".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "fetch_epoch_archive_fee_items".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
