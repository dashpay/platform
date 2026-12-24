use grovedb::TransactionArg;

use crate::drive::Drive;
use crate::fees::get_overflow_error;

use crate::error::Error;
use dpp::block::epoch::Epoch;
use dpp::block::pool_credits::StorageAndProcessingPoolCredits;

use dpp::version::PlatformVersion;

impl Drive {
    /// Gets the total credits to be distributed for the Epoch.
    pub(super) fn get_epoch_total_credits_for_distribution_v1(
        &self,
        epoch_tree: &Epoch,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<StorageAndProcessingPoolCredits, Error> {
        let storage_pool_credits = self.get_epoch_storage_credits_for_distribution(
            epoch_tree,
            transaction,
            platform_version,
        )?;

        let processing_pool_credits = self.get_epoch_processing_credits_for_distribution(
            epoch_tree,
            transaction,
            platform_version,
        )?;

        let archive_pool_credits = self.get_epoch_archive_credits_for_distribution(
            epoch_tree,
            transaction,
            platform_version,
        )?;

        Ok(StorageAndProcessingPoolCredits {
            archive_pool_credits,
            storage_pool_credits,
            processing_pool_credits,
            total_credits: storage_pool_credits
                .checked_add(processing_pool_credits)
                .and_then(|subtotal| subtotal.checked_add(archive_pool_credits))
                .ok_or_else(|| {
                    get_overflow_error("overflow getting total credits for distribution")
                })?,
        })
    }
}
