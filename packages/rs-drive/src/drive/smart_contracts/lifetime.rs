//! What is stored for a known time.

use crate::drive::document::expiration::pricing::document_ttl_pricing;
use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use dpp::block::block_info::BlockInfo;
use dpp::prelude::TimestampMillis;
use dpp::version::PlatformVersion;

impl Drive {
    /// Prices writes by how long they stay, like those of a document with a `ttl`: whoever writes
    /// them pays for that time and gets no refund.
    ///
    /// An entry may outlast its time by the blocks that are behind with removing it.
    pub(super) fn store_until(
        &self,
        removed_at_ms: TimestampMillis,
        writes: Vec<LowLevelDriveOperation>,
        block_info: &BlockInfo,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        let pricing = document_ttl_pricing(
            removed_at_ms.saturating_sub(block_info.time_ms),
            self.config.epoch_time_length_s,
            self.config.epochs_per_era,
            &platform_version.fee_version,
        )?;
        Ok(writes
            .into_iter()
            .map(|write| write.retag_document_ttl(pricing))
            .collect())
    }
}
