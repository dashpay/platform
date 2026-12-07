mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Removes every flip of every emergency switch that the given masternodes stored: the
    /// flips of masternodes that left the list.
    ///
    /// # Parameters
    /// - `pro_tx_hashes`: the masternodes.
    /// - `transaction`: the transaction to write in.
    /// - `platform_version`: the platform version.
    pub fn remove_emergency_switch_flips_given_by_identities(
        &self,
        pro_tx_hashes: &[Vec<u8>],
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        match platform_version
            .drive
            .methods
            .vote
            .emergency_switch
            .remove_emergency_switch_flips_given_by_identities
        {
            Some(0) => self.remove_emergency_switch_flips_given_by_identities_v0(
                pro_tx_hashes,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "remove_emergency_switch_flips_given_by_identities".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "remove_emergency_switch_flips_given_by_identities".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
