mod v0;

use crate::error::drive::DriveError;
use crate::error::Error;
use crate::query::emergency_switch_query::EmergencySwitchFlipsDriveQuery;
use crate::verify::RootHash;
use dpp::version::PlatformVersion;
use dpp::voting::emergency_switch::EvonodeEmergencySwitchFlip;

impl EmergencySwitchFlipsDriveQuery {
    /// Verifies a proof of the evonodes' stored flips of one emergency switch, by the method
    /// version the platform version selects (`verify.voting.verify_emergency_switch_flips_proof`,
    /// not active before protocol version 16).
    ///
    /// # Parameters
    /// - `proof`: the proof.
    /// - `platform_version`: the platform version.
    ///
    /// # Returns
    /// The root hash and each evonode's pro tx hash with its flip, in pro tx hash order.
    pub fn verify_emergency_switch_flips_proof(
        &self,
        proof: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, Vec<EvonodeEmergencySwitchFlip>), Error> {
        match platform_version
            .drive
            .methods
            .verify
            .voting
            .verify_emergency_switch_flips_proof
        {
            Some(0) => self.verify_emergency_switch_flips_proof_v0(proof, platform_version),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "verify_emergency_switch_flips_proof".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "verify_emergency_switch_flips_proof".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
