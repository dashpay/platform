mod v0;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::fee::fee_result::FeeResult;
use dpp::version::PlatformVersion;
use drive::grovedb::Transaction;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Runs the scheduled calls that are due, before the state transitions of the block. Each is
    /// paid from the bucket its contract named, when it runs, and dropped when that cannot pay.
    ///
    /// # Returns
    /// What the calls paid, and what the fee pools owe for refunds that were paid out.
    pub(crate) fn run_contract_jobs(
        &self,
        block_platform_state: &PlatformState,
        block_info: &BlockInfo,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<FeeResult, Error> {
        match platform_version
            .drive_abci
            .methods
            .smart_contracts
            .run_contract_jobs
        {
            None => Ok(FeeResult::default()),
            Some(0) => self.run_contract_jobs_v0(
                block_platform_state,
                block_info,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "run_contract_jobs".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}
