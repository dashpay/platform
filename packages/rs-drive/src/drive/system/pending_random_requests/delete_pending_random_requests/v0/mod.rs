use crate::drive::system::misc_path;
use crate::drive::system::pending_random_requests::PENDING_RANDOM_REQUESTS_KEY;
use crate::drive::Drive;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    #[inline(always)]
    pub(super) fn delete_pending_random_requests_v0(
        &self,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        self.grove_delete(
            (&misc_path()).into(),
            PENDING_RANDOM_REQUESTS_KEY,
            transaction,
            &mut vec![],
            &platform_version.drive,
        )
    }
}
