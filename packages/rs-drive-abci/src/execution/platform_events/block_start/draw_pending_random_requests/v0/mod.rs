use crate::abci::AbciError;
use crate::error::Error;
use crate::metrics::random_draw_failed;
use crate::platform_types::platform::Platform;
use crate::rpc::core::CoreRPCLike;
use dpp::version::PlatformVersion;
use drive::drive::system::pending_random_requests::PendingRandomRequests;
use drive::grovedb::Transaction;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    #[inline(always)]
    pub(super) fn draw_pending_random_requests_v0(
        &self,
        last_block_seed: Option<&[u8; 96]>,
        transaction: &Transaction,
        last_committed_platform_version: &PlatformVersion,
    ) -> Result<Option<AbciError>, Error> {
        let pending = self
            .drive
            .fetch_pending_random_requests(Some(transaction), last_committed_platform_version)?;
        let refusal = |reason: &str| Ok(Some(AbciError::InvalidLastBlockSeed(reason.to_string())));
        let (PendingRandomRequests::V0(requests), seed) = match (pending, last_block_seed) {
            (None, None) => return Ok(None),
            (None, Some(_)) => return refusal("the last block asked for none"),
            (Some(_), None) => return refusal("the last block asked for one"),
            (Some(pending), Some(seed)) => (pending, seed),
        };

        let requesting_platform_version = PlatformVersion::get(requests.protocol_version)?;
        let draws = self.drive.draw_random_document_properties(
            seed,
            &requests.documents,
            &requests.block_info,
            Some(transaction),
            requesting_platform_version,
        )?;
        for (request, error) in &draws.undrawn {
            tracing::error!(
                contract_id = %request.contract_id,
                document_type = request.document_type_name,
                document_id = %request.document_id,
                requested_at_height = requests.block_info.height,
                %error,
                "could not write the random values of a document, which stays without them",
            );
            random_draw_failed();
        }
        self.drive
            .delete_pending_random_requests(Some(transaction), last_committed_platform_version)?;

        tracing::debug!(
            requested_at_height = requests.block_info.height,
            requested_documents = requests.documents.len(),
            drawn_documents = draws.drawn,
            undrawn_documents = draws.undrawn.len(),
            "drew the random values the last block asked for",
        );

        Ok(None)
    }
}
