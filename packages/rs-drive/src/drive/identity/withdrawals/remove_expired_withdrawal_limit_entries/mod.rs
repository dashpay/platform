mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::prelude::{CoreBlockHeight, TimestampMillis};
use grovedb::TransactionArg;
use platform_version::version::PlatformVersion;

impl Drive {
    /// Removes what the withdrawal limits no longer read, in one batch:
    ///
    /// * the withdrawal reservations and the credit inflows of the daily withdrawal limit, each
    ///   keyed by the block time it stops counting, before `block_time_ms`;
    /// * the Core credit pool balances of the Core-anchored limit, keyed by Core height, before
    ///   `oldest_read_core_height`.
    ///
    /// Nothing is billed. The total credits history is pruned where it is recorded, by
    /// `record_total_credits_history`.
    ///
    /// # Parameters
    ///
    /// * `block_time_ms`: The time of the block. An entry keyed by exactly this time stays.
    /// * `oldest_read_core_height`: The oldest Core height whose balance is still read; that
    ///   balance stays. `None` removes no balance.
    /// * `limit`: The most entries removed from each of the three trees.
    /// * `transaction`: The GroveDB transaction.
    /// * `platform_version`: The platform version.
    ///
    /// # Returns
    ///
    /// * `Ok(())` once they are removed.
    /// * `Err(Error)` when the method version is unknown or not active, or the removal fails.
    pub fn remove_expired_withdrawal_limit_entries(
        &self,
        block_time_ms: TimestampMillis,
        oldest_read_core_height: Option<CoreBlockHeight>,
        limit: u16,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        match platform_version
            .drive
            .methods
            .identity
            .withdrawals
            .remove_expired_withdrawal_limit_entries
        {
            Some(0) => self.remove_expired_withdrawal_limit_entries_v0(
                block_time_ms,
                oldest_read_core_height,
                limit,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "remove_expired_withdrawal_limit_entries".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "remove_expired_withdrawal_limit_entries".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
