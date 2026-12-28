mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::fee::Credits;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Fetches the total credits Platform holds. The read is one item and is not billed.
    ///
    /// # Parameters
    ///
    /// * `transaction`: The GroveDB transaction; `None` reads the committed state.
    /// * `platform_version`: The platform version.
    ///
    /// # Returns
    ///
    /// * `Ok(Some(Credits))`: The total credits.
    /// * `Ok(None)`: When no total was ever stored, which is so only before the initial state
    ///   structure is created.
    /// * `Err(Error)` when the method version is unknown or the read fails.
    pub fn fetch_total_system_credits(
        &self,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Option<Credits>, Error> {
        match platform_version
            .drive
            .methods
            .balances
            .fetch_total_system_credits
        {
            0 => self.fetch_total_system_credits_v0(transaction, platform_version),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "fetch_total_system_credits".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}
