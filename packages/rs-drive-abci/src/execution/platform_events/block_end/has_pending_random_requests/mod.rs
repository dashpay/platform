mod v0;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::rpc::core::CoreRPCLike;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Whether the block that left this state asked its random beacon for anything (protocol
    /// version 17), so that the next block has to carry its seed. It is what
    /// `BlockExecutionOutcome::seed_required` said when the block ran.
    ///
    /// # Parameters
    /// - `transaction`: the block's transaction, or `None` for the committed state.
    /// - `platform_version`: selects the method version, that of the block; `None` before
    ///   protocol version 17.
    ///
    /// # Returns
    /// `true` when random requests are stored.
    pub(crate) fn has_pending_random_requests(
        &self,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        match platform_version
            .drive_abci
            .methods
            .block_end
            .has_pending_random_requests
        {
            None => Ok(false),
            Some(0) => self.has_pending_random_requests_v0(transaction, platform_version),
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "has_pending_random_requests".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}
