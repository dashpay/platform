use crate::drive::system::misc_path;
use crate::drive::system::pending_random_requests::{
    PendingRandomRequests, PENDING_RANDOM_REQUESTS_KEY,
};
use crate::drive::Drive;
use crate::error::Error;
use crate::util::grove_operations::DirectQueryType;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    #[inline(always)]
    pub(super) fn fetch_pending_random_requests_v0(
        &self,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Option<PendingRandomRequests>, Error> {
        self.grove_get_raw_optional(
            (&misc_path()).into(),
            PENDING_RANDOM_REQUESTS_KEY,
            DirectQueryType::StatefulDirectQuery,
            transaction,
            &mut vec![],
            &platform_version.drive,
        )?
        .map(|element| PendingRandomRequests::from_bytes(&element.into_item_bytes()?))
        .transpose()
    }
}
