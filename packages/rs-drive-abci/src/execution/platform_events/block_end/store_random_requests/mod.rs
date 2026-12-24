mod v0;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::version::PlatformVersion;
use drive::drive::document::draw_random_document_properties::RandomDocumentRequest;
use drive::grovedb::Transaction;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Stores what the block's transitions ask its random beacon for (protocol version 17),
    /// which the next block draws (`draw_pending_random_requests`), before the block's root hash
    /// is read. Nothing is written for a block that asks for nothing.
    ///
    /// # Parameters
    /// - `random_requests`: the documents the block created with values to draw, in the order
    ///   the block executed them.
    /// - `block_info`: the block.
    /// - `transaction`: the block's transaction.
    /// - `platform_version`: selects the method version; `None` before protocol version 17.
    ///
    /// # Returns
    /// Whether the block asks for anything, and so whether the next one needs its seed.
    pub(in crate::execution) fn store_random_requests(
        &self,
        random_requests: &[RandomDocumentRequest],
        block_info: &BlockInfo,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        match platform_version
            .drive_abci
            .methods
            .block_end
            .store_random_requests
        {
            None => Ok(false),
            Some(0) => self.store_random_requests_v0(
                random_requests,
                block_info,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "store_random_requests".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}
