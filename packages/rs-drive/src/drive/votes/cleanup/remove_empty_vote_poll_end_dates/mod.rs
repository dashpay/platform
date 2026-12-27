mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::prelude::TimestampMillis;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Removes the end dates up to `end_time` that list no vote poll, among the first `limit`
    /// end dates.
    ///
    /// Such an end date ends nothing yet takes a slot of a limited read of the due vote polls, so
    /// enough of them would stall every vote poll due after them. Each is deleted at once, not in
    /// a batch, so that a read that follows in the same transaction reaches the vote polls behind
    /// them. Nothing is billed.
    ///
    /// # Parameters
    /// - `end_time`: The last end date looked at.
    /// - `limit`: The most end dates looked at, earliest first. One that lists a vote poll counts
    ///   too.
    /// - `transaction`: The transaction to read and delete in.
    /// - `platform_version`: The platform version.
    ///
    /// # Returns
    /// `Ok(())` once they are removed.
    pub fn remove_empty_vote_poll_end_dates(
        &self,
        end_time: TimestampMillis,
        limit: u16,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        match platform_version
            .drive
            .methods
            .vote
            .cleanup
            .remove_empty_vote_poll_end_dates
        {
            Some(0) => self.remove_empty_vote_poll_end_dates_v0(
                end_time,
                limit,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "remove_empty_vote_poll_end_dates".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "remove_empty_vote_poll_end_dates".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
