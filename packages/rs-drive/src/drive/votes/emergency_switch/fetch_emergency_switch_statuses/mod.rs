mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::version::PlatformVersion;
use dpp::voting::emergency_switch::{EmergencySwitch, EmergencySwitchStatus};
use grovedb::TransactionArg;
use std::collections::BTreeMap;

impl Drive {
    /// The stored status of every emergency switch that has one. A switch nobody has voted on
    /// has none: its status is the default one.
    ///
    /// # Parameters
    /// - `transaction`: the transaction to read in.
    /// - `platform_version`: the platform version.
    ///
    /// # Returns
    /// The statuses, by switch.
    pub fn fetch_emergency_switch_statuses(
        &self,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<BTreeMap<EmergencySwitch, EmergencySwitchStatus>, Error> {
        match platform_version
            .drive
            .methods
            .vote
            .emergency_switch
            .fetch_emergency_switch_statuses
        {
            Some(0) => self.fetch_emergency_switch_statuses_v0(transaction, platform_version),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "fetch_emergency_switch_statuses".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "fetch_emergency_switch_statuses".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
