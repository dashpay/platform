use crate::drive::credit_pools::decode_archive_fee_sum_item::decode_archive_fee_sum_item;
use crate::drive::credit_pools::epochs::epoch_key_constants::KEY_POOL_ARCHIVE_FEES;
use crate::drive::credit_pools::epochs::paths::EpochProposers;
use crate::drive::Drive;
use crate::error::Error;
use dpp::block::epoch::Epoch;
use dpp::fee::Credits;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    #[inline(always)]
    pub(super) fn get_epoch_archive_credits_for_distribution_v0(
        &self,
        epoch: &Epoch,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, Error> {
        match self
            .grove
            .get_raw_optional(
                epoch.get_path().as_slice().into(),
                KEY_POOL_ARCHIVE_FEES,
                transaction,
                &platform_version.drive.grove_version,
            )
            .value?
        {
            None => Ok(0),
            Some(element) => decode_archive_fee_sum_item(element),
        }
    }
}
