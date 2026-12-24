mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::version::PlatformVersion;

impl Drive {
    /// Proves the most recent anchor recorded for a shielded pool, the credit pool or a token's.
    /// `Drive::verify_most_recent_shielded_anchor` checks the proof of the credit pool, and
    /// `Drive::verify_most_recent_token_shielded_pool_anchor` that of a token's.
    ///
    /// # Parameters
    /// * `anchors_by_height_path`: The path of the pool's anchors-by-height tree.
    /// * `platform_version`: The platform version selecting the method's generation.
    ///
    /// # Returns
    /// * `Ok(Vec<u8>)`: The proof, of committed state. It proves a pool that does not exist
    ///   absent.
    /// * `Err(Error)` when the method version is unknown or the proof fails.
    pub fn prove_latest_recorded_shielded_pool_anchor(
        &self,
        anchors_by_height_path: Vec<Vec<u8>>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Error> {
        match platform_version
            .drive
            .methods
            .shielded
            .prove_latest_recorded_anchor
        {
            0 => self.prove_latest_recorded_shielded_pool_anchor_v0(
                anchors_by_height_path,
                platform_version,
            ),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "prove_latest_recorded_shielded_pool_anchor".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}
