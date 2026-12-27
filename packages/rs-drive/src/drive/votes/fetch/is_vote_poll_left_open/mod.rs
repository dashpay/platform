mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Whether a vote poll's end left it open: its time passed, but its winner could not be
    /// awarded, so nothing was recorded or cleaned up. Its record still says it is started, and
    /// it is told by the end date that lists it,
    /// [`VOTE_POLLS_LEFT_OPEN_END_DATE`](crate::drive::votes::paths::VOTE_POLLS_LEFT_OPEN_END_DATE).
    /// The read is not billed.
    ///
    /// # Parameters
    /// - `vote_poll_id`: The vote poll's unique id.
    /// - `transaction`: The transaction to read in.
    /// - `platform_version`: The platform version.
    ///
    /// # Returns
    /// `true` when the vote poll was left open. `false` for any other: one that is under way,
    /// one that finished, and one that never existed.
    pub fn is_vote_poll_left_open(
        &self,
        vote_poll_id: Identifier,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        match platform_version
            .drive
            .methods
            .vote
            .fetch
            .is_vote_poll_left_open
        {
            Some(0) => self.is_vote_poll_left_open_v0(vote_poll_id, transaction, platform_version),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "is_vote_poll_left_open".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "is_vote_poll_left_open".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
