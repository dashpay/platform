mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::block::epoch::Epoch;
use dpp::version::PlatformVersion;

impl Drive {
    /// Proves the total credits in Platform: the credits stored, the unpaid epoch's index and the
    /// Core height that epoch started at, from which the client works out the rewards not yet
    /// added to them. `Drive::verify_total_credits_in_system` checks the proof.
    ///
    /// # Parameters
    /// * `unpaid_epoch`: The oldest epoch that was not paid out yet.
    /// * `platform_version`: The platform version selecting the method's generation.
    ///
    /// # Returns
    /// * `Ok(Vec<u8>)`: The proof, of committed state.
    /// * `Err(Error)` when the method version is unknown or the proof fails.
    pub fn prove_total_credits_in_platform(
        &self,
        unpaid_epoch: &Epoch,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Error> {
        match platform_version
            .drive
            .methods
            .balances
            .prove_total_credits_in_platform
        {
            0 => self.prove_total_credits_in_platform_v0(unpaid_epoch, platform_version),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "prove_total_credits_in_platform".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}
