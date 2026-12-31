mod v0;
mod v1;

use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;
use drive::util::batch::DriveOperation;

use crate::error::Error;

use crate::execution::types::block_fees::BlockFees;

use crate::execution::types::epoch_change_fee_distribution_outcome::EpochChangeFeeDistributionOutcome;

use crate::error::execution::ExecutionError;
use crate::execution::types::block_execution_context::BlockExecutionContext;

use crate::platform_types::platform::Platform;

impl<CoreRPCLike> Platform<CoreRPCLike> {
    /// Initialize the epoch and distribute accumulated fees.
    ///
    /// # Parameters
    ///
    /// The block context supplies the current and previous epochs. Pending refunds from
    /// `block_fees` survive the change. Reads use `transaction` and operations join `batch`
    /// under the rules of `platform_version`.
    ///
    /// # Returns
    ///
    /// The distributions and their remainders, or `None` at genesis.
    pub fn add_process_epoch_change_operations(
        &self,
        block_execution_context: &BlockExecutionContext,
        block_fees: &BlockFees,
        transaction: TransactionArg,
        batch: &mut Vec<DriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Option<EpochChangeFeeDistributionOutcome>, Error> {
        match platform_version
            .drive_abci
            .methods
            .block_fee_processing
            .add_process_epoch_change_operations
        {
            0 => self.add_process_epoch_change_operations_v0(
                block_execution_context,
                block_fees,
                transaction,
                batch,
                platform_version,
            ),
            1 => self.add_process_epoch_change_operations_v1(
                block_execution_context,
                block_fees,
                transaction,
                batch,
                platform_version,
            ),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "add_process_epoch_change_operations".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}
