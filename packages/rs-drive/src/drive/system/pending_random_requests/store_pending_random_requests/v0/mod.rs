use crate::drive::system::misc_path;
use crate::drive::system::pending_random_requests::{
    PendingRandomRequests, PENDING_RANDOM_REQUESTS_KEY,
};
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::{Element, TransactionArg};

impl Drive {
    #[inline(always)]
    pub(super) fn store_pending_random_requests_v0(
        &self,
        requests: &PendingRandomRequests,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let inserted = self.grove_insert_if_not_exists(
            (&misc_path()).into(),
            PENDING_RANDOM_REQUESTS_KEY,
            Element::Item(requests.to_bytes()?, None),
            transaction,
            None,
            &platform_version.drive,
        )?;
        if !inserted {
            return Err(Error::Drive(DriveError::CorruptedCodeExecution(
                "the random requests of a block are drawn before the next ones are stored",
            )));
        }
        Ok(())
    }
}
