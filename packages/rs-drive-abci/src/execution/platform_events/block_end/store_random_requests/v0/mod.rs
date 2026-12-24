use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::version::PlatformVersion;
use drive::drive::document::draw_random_document_properties::RandomDocumentRequest;
use drive::drive::system::pending_random_requests::{
    PendingRandomRequests, PendingRandomRequestsV0,
};
use drive::grovedb::Transaction;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    #[inline(always)]
    pub(super) fn store_random_requests_v0(
        &self,
        random_requests: &[RandomDocumentRequest],
        block_info: &BlockInfo,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        if random_requests.is_empty() {
            return Ok(false);
        }
        self.drive.store_pending_random_requests(
            &PendingRandomRequests::V0(PendingRandomRequestsV0 {
                block_info: *block_info,
                protocol_version: platform_version.protocol_version,
                documents: random_requests.to_vec(),
            }),
            Some(transaction),
            platform_version,
        )?;
        Ok(true)
    }
}
