use crate::drive::document::expiration::RemovedExpiredDocuments;
use crate::drive::document::index_levels::own_levels;
use crate::drive::Drive;
use crate::error::Error;
use dpp::block::block_info::BlockInfo;
use dpp::document::DocumentV0Getters;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// As version 0, but a document weighs the index levels that it has itself, as an order counted
    /// them when it was written. So no more weight can come than blocks have time to count.
    #[inline(always)]
    pub(super) fn remove_expired_documents_v1(
        &self,
        block_info: &BlockInfo,
        limit: u16,
        weight_budget: u32,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<RemovedExpiredDocuments, Error> {
        self.remove_expired_documents_weighing(
            block_info,
            limit,
            weight_budget,
            |document_type, document| own_levels(document_type, Some(document.properties())),
            transaction,
            platform_version,
        )
    }
}
