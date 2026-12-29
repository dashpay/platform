mod v0;

use crate::abci::AbciError;
use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::rpc::core::CoreRPCLike;
use dpp::version::PlatformVersion;
use drive::grovedb::Transaction;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Draws what the last block asked its random seed for (protocol version 17), from the
    /// seed of that block, which the block being run carries: it fills the pending `sys.random`
    /// properties of the documents the last block created and removes the stored requests.
    /// A document whose values cannot be written stays without them, for good: it is logged as an
    /// error and counted (`abci_failed_random_draws_total`), and the draw goes on with the next.
    ///
    /// Runs before the block changes anything, the events of a protocol change included, with
    /// the block info and at the protocol version of the block that asked, so nothing happened
    /// between the requests and their draw but the rest of that block. Nobody pays: each create
    /// prepaid its draw.
    ///
    /// The seed is a threshold signature the quorum of the last block makes once that block is
    /// committed. The consensus engine verifies it; this only holds the block to carrying one
    /// exactly when the state holds requests.
    ///
    /// # Parameters
    /// - `last_block_seed`: the seed the block carries, if it does.
    /// - `transaction`: the block's transaction.
    /// - `last_committed_platform_version`: the platform version of the last block, which stored
    ///   the requests; it selects the method version.
    ///
    /// # Returns
    /// `None` once nothing is pending; what to refuse the block with when it carries a seed
    /// nothing waits for, or lacks the one the requests wait for.
    pub(in crate::execution) fn draw_pending_random_requests(
        &self,
        last_block_seed: Option<&[u8; 96]>,
        transaction: &Transaction,
        last_committed_platform_version: &PlatformVersion,
    ) -> Result<Option<AbciError>, Error> {
        match last_committed_platform_version
            .drive_abci
            .methods
            .block_start
            .draw_pending_random_requests
        {
            None if last_block_seed.is_none() => Ok(None),
            None => Ok(Some(AbciError::InvalidLastBlockSeed(
                "no block asks for one at this protocol version".to_string(),
            ))),
            Some(0) => self.draw_pending_random_requests_v0(
                last_block_seed,
                transaction,
                last_committed_platform_version,
            ),
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "draw_pending_random_requests".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}
