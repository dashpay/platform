use crate::drive::credit_pools::decode_archive_fee_sum_item::decode_archive_fee_sum_item;
use crate::drive::credit_pools::epochs::epochs_root_tree_key_constants::KEY_ARCHIVE_FEE_POOL;
use crate::drive::credit_pools::pools_path;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::fee::Credits;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    #[inline(always)]
    pub(super) fn get_archive_fees_from_distribution_pool_v0(
        &self,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, Error> {
        match self
            .grove
            .get_raw_optional(
                pools_path().as_slice().into(),
                KEY_ARCHIVE_FEE_POOL,
                transaction,
                &platform_version.drive.grove_version,
            )
            .value?
        {
            None => Err(Error::Drive(DriveError::CorruptedCodeExecution(
                "archive fee pool is missing",
            ))),
            Some(element) => decode_archive_fee_sum_item(element),
        }
    }
}
