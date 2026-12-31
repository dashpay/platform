mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::util::batch::GroveDbOpBatch;
use dpp::fee::epoch::SignedCreditsPerEpoch;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Adds nonzero archive shares to their epoch balances in ascending epoch order.
    ///
    /// # Parameters
    ///
    /// The batch to extend, shares by epoch, transaction and active platform version.
    ///
    /// # Returns
    ///
    /// Success after appending all inserts. An error leaves the batch unchanged.
    pub fn add_update_epoch_archive_fee_pools_operations(
        &self,
        batch: &mut GroveDbOpBatch,
        shares: SignedCreditsPerEpoch,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        match platform_version
            .drive
            .methods
            .credit_pools
            .epochs
            .add_update_epoch_archive_fee_pools_operations
        {
            Some(0) => self.add_update_epoch_archive_fee_pools_operations_v0(
                batch,
                shares,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "add_update_epoch_archive_fee_pools_operations".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "add_update_epoch_archive_fee_pools_operations".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
