mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::version::PlatformVersion;

impl Drive {
    /// Proves every anchor a shielded pool keeps, the credit pool or a token's, without a limit:
    /// a caller that has to bound the proof counts them first with
    /// [`Drive::read_shielded_pool_anchors`]. `Drive::verify_shielded_anchors` checks the proof of
    /// the credit pool, and `Drive::verify_token_shielded_pool_anchors` that of a token's.
    ///
    /// # Parameters
    /// * `anchors_path`: The path of the pool's anchors tree.
    /// * `platform_version`: The platform version selecting the method's generation.
    ///
    /// # Returns
    /// * `Ok(Vec<u8>)`: The proof, of committed state. It proves a pool that does not exist
    ///   absent.
    /// * `Err(Error)` when the method version is unknown or the proof fails.
    pub fn prove_shielded_pool_anchors(
        &self,
        anchors_path: Vec<Vec<u8>>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Error> {
        match platform_version.drive.methods.shielded.prove_anchors {
            0 => self.prove_shielded_pool_anchors_v0(anchors_path, platform_version),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "prove_shielded_pool_anchors".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}
