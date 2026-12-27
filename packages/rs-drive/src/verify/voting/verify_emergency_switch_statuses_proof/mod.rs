mod v0;

use crate::error::drive::DriveError;
use crate::error::Error;
use crate::query::emergency_switch_query::EmergencySwitchStatusesDriveQuery;
use crate::verify::RootHash;
use dpp::version::PlatformVersion;
use dpp::voting::emergency_switch::{EmergencySwitch, EmergencySwitchStatus};
use std::collections::BTreeMap;

impl EmergencySwitchStatusesDriveQuery {
    /// Verifies a proof of the stored status of every emergency switch, by the method version
    /// the platform version selects (`verify.voting.verify_emergency_switch_statuses_proof`, not
    /// active before protocol version 16).
    ///
    /// # Parameters
    /// - `proof`: the proof.
    /// - `platform_version`: the platform version.
    ///
    /// # Returns
    /// The root hash and the proved statuses, by switch. A switch nobody has voted on has no
    /// stored status and is not among them: its status is the default one.
    pub fn verify_emergency_switch_statuses_proof(
        &self,
        proof: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, BTreeMap<EmergencySwitch, EmergencySwitchStatus>), Error> {
        match platform_version
            .drive
            .methods
            .verify
            .voting
            .verify_emergency_switch_statuses_proof
        {
            Some(0) => self.verify_emergency_switch_statuses_proof_v0(proof, platform_version),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "verify_emergency_switch_statuses_proof".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "verify_emergency_switch_statuses_proof".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
