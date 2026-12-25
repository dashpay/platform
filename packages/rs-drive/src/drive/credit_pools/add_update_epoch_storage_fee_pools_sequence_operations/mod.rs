mod v0;
mod v1;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::util::batch::GroveDbOpBatch;
use dpp::fee::epoch::SignedCreditsPerEpoch;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Adds storage fee updates for consecutive epochs in ascending order.
    ///
    /// # Parameters
    ///
    /// `batch` receives the writes for the signed deltas in `credits_per_epochs`.
    /// `transaction` selects the snapshot and `platform_version` selects the query.
    ///
    /// # Returns
    ///
    /// An error if the sequence has gaps, a balance is invalid, or the query fails.
    pub fn add_update_epoch_storage_fee_pools_sequence_operations(
        &self,
        batch: &mut GroveDbOpBatch,
        credits_per_epochs: SignedCreditsPerEpoch,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        match platform_version
            .drive
            .methods
            .credit_pools
            .add_update_epoch_storage_fee_pools_sequence_operations
        {
            0 => self.add_update_epoch_storage_fee_pools_sequence_operations_v0(
                batch,
                credits_per_epochs,
                transaction,
                platform_version,
            ),
            1 => self.add_update_epoch_storage_fee_pools_sequence_operations_v1(
                batch,
                credits_per_epochs,
                transaction,
                platform_version,
            ),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "add_update_epoch_storage_fee_pools_sequence_operations".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}
