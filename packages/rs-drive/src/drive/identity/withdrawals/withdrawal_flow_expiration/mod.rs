mod v0;
pub(super) mod v1;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::prelude::TimestampMillis;
use grovedb::TransactionArg;
use platform_version::version::PlatformVersion;

impl Drive {
    /// The key of what enters or leaves Platform in a block, in the trees that the daily
    /// withdrawal limit adds up: the block time at which it stops counting.
    ///
    /// # Parameters
    ///
    /// * `block_time_ms`: The time of the block.
    /// * `counted_for_ms`: How long it counts.
    /// * `transaction`: The GroveDB transaction.
    /// * `platform_version`: The platform version.
    pub(crate) fn withdrawal_flow_expiration(
        &self,
        block_time_ms: TimestampMillis,
        counted_for_ms: TimestampMillis,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<TimestampMillis, Error> {
        match platform_version
            .drive
            .methods
            .identity
            .withdrawals
            .withdrawal_flow_expiration
        {
            0 => Ok(self.withdrawal_flow_expiration_v0(block_time_ms, counted_for_ms)),
            1 => self.withdrawal_flow_expiration_v1(
                block_time_ms,
                counted_for_ms,
                transaction,
                platform_version,
            ),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "withdrawal_flow_expiration".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}
