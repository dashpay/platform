mod v0;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::epoch_change_fee_distribution_outcome::ArchiveFeeDistributionOutcome;
use crate::platform_types::platform::Platform;
use dpp::block::epoch::EpochIndex;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;
use drive::util::batch::GroveDbOpBatch;

impl<C> Platform<C> {
    /// Reclaim skipped shares and spread the archive pool over the perpetual schedule.
    ///
    /// # Parameters
    ///
    /// The previous block's epoch and the current epoch delimit the skipped range.
    /// Reads use `transaction` and writes join the epoch initialization `batch` under
    /// the selected `platform_version`.
    ///
    /// # Returns
    ///
    /// The amount available, its rounding remainder and the amount recycled.
    pub(in crate::execution::platform_events) fn add_distribute_archive_fee_to_epochs_operations(
        &self,
        current_epoch_index: EpochIndex,
        previous_epoch_index: Option<EpochIndex>,
        transaction: TransactionArg,
        batch: &mut GroveDbOpBatch,
        platform_version: &PlatformVersion,
    ) -> Result<ArchiveFeeDistributionOutcome, Error> {
        match platform_version
            .drive_abci
            .methods
            .fee_pool_inwards_distribution
            .add_distribute_archive_fee_to_epochs_operations
        {
            Some(0) => self.add_distribute_archive_fee_to_epochs_operations_v0(
                current_epoch_index,
                previous_epoch_index,
                transaction,
                batch,
                platform_version,
            ),
            Some(version) => Err(ExecutionError::UnknownVersionMismatch {
                method: "add_distribute_archive_fee_to_epochs_operations".to_string(),
                known_versions: vec![0],
                received: version,
            }
            .into()),
            None => Err(ExecutionError::VersionNotActive {
                method: "add_distribute_archive_fee_to_epochs_operations".to_string(),
                known_versions: vec![0],
            }
            .into()),
        }
    }
}
