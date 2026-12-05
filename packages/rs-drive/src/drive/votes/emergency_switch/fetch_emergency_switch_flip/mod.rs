mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use dpp::version::PlatformVersion;
use dpp::voting::emergency_switch::{EmergencySwitch, EmergencySwitchFlip};
use grovedb::TransactionArg;

impl Drive {
    /// An evonode's stored flip of an emergency switch, or `None` when it never voted on the
    /// switch.
    ///
    /// # Parameters
    /// - `switch`: the switch.
    /// - `pro_tx_hash`: the evonode.
    /// - `transaction`: the transaction to read in.
    /// - `drive_operations`: where the read's cost is added.
    /// - `platform_version`: the platform version.
    ///
    /// # Returns
    /// The flip, or `None`.
    pub fn fetch_emergency_switch_flip(
        &self,
        switch: EmergencySwitch,
        pro_tx_hash: [u8; 32],
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Option<EmergencySwitchFlip>, Error> {
        match platform_version
            .drive
            .methods
            .vote
            .emergency_switch
            .fetch_emergency_switch_flip
        {
            Some(0) => self.fetch_emergency_switch_flip_v0(
                switch,
                pro_tx_hash,
                transaction,
                drive_operations,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "fetch_emergency_switch_flip".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "fetch_emergency_switch_flip".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
