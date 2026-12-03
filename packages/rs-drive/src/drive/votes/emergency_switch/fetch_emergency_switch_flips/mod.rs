mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::version::PlatformVersion;
use dpp::voting::emergency_switch::{EmergencySwitch, EvonodeEmergencySwitchFlip};
use grovedb::TransactionArg;

impl Drive {
    /// The stored flips of one emergency switch, in pro tx hash order. A stored flip says
    /// whether its evonode has the switch flipped; an evonode that withdrew its flip still
    /// has one, which says so.
    ///
    /// # Parameters
    /// - `switch`: the switch.
    /// - `start_at`: the pro tx hash to start at, and whether it is included; `None` starts at
    ///   the first flip.
    /// - `limit`: the most flips to return; `None` returns them all.
    /// - `transaction`: the transaction to read in.
    /// - `platform_version`: the platform version.
    ///
    /// # Returns
    /// Each evonode's pro tx hash with its flip.
    pub fn fetch_emergency_switch_flips(
        &self,
        switch: EmergencySwitch,
        start_at: Option<([u8; 32], bool)>,
        limit: Option<u16>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<EvonodeEmergencySwitchFlip>, Error> {
        match platform_version
            .drive
            .methods
            .vote
            .emergency_switch
            .fetch_emergency_switch_flips
        {
            Some(0) => self.fetch_emergency_switch_flips_v0(
                switch,
                start_at,
                limit,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "fetch_emergency_switch_flips".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "fetch_emergency_switch_flips".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
