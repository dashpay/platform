mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use grovedb::TransactionArg;
use platform_version::version::PlatformVersion;

impl Drive {
    /// Whether the queue holds an untied withdrawal transaction: one that was pooled and is not
    /// signed yet. It looks at one element of the queue and is not billed.
    ///
    /// # Parameters
    ///
    /// * `transaction`: The GroveDB transaction.
    /// * `platform_version`: The platform version.
    ///
    /// # Returns
    ///
    /// * `Ok(true)` when at least one is queued, `Ok(false)` when the queue is empty.
    /// * `Err(Error)` when the method version is unknown or the read fails.
    pub fn has_queued_untied_withdrawal_transactions(
        &self,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        match platform_version
            .drive
            .methods
            .identity
            .withdrawals
            .transaction
            .queue
            .has_queued_untied_withdrawal_transactions
        {
            0 => self.has_queued_untied_withdrawal_transactions_v0(transaction, platform_version),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "has_queued_untied_withdrawal_transactions".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}
