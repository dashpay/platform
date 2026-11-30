mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::version::PlatformVersion;
use dpp::voting::emergency_switch::{EmergencySwitch, EmergencySwitchStatus};
use grovedb::TransactionArg;

impl Drive {
    /// Stores the status of an emergency switch, replacing the one it had. Written by the
    /// system when a block advances the switch; nobody is charged for it.
    ///
    /// # Parameters
    /// - `switch`: the switch.
    /// - `status`: its status.
    /// - `transaction`: the transaction to write in.
    /// - `platform_version`: the platform version.
    pub fn store_emergency_switch_status(
        &self,
        switch: EmergencySwitch,
        status: &EmergencySwitchStatus,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        match platform_version
            .drive
            .methods
            .vote
            .emergency_switch
            .store_emergency_switch_status
        {
            Some(0) => {
                self.store_emergency_switch_status_v0(switch, status, transaction, platform_version)
            }
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "store_emergency_switch_status".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "store_emergency_switch_status".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
