mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::version::PlatformVersion;

impl Drive {
    /// Proves the number of notes of a shielded pool, the credit pool or a token's.
    /// `Drive::verify_shielded_notes_count` checks the proof of the credit pool, and
    /// `Drive::verify_token_shielded_pool_notes_count` that of a token's.
    ///
    /// # Parameters
    /// * `pool_path`: The path of the pool.
    /// * `platform_version`: The platform version selecting the method's generation.
    ///
    /// # Returns
    /// * `Ok(Vec<u8>)`: The proof, of committed state. It proves a pool that does not exist
    ///   absent.
    /// * `Err(Error)` when the method version is unknown or the proof fails.
    pub fn prove_shielded_pool_notes_count(
        &self,
        pool_path: Vec<Vec<u8>>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Error> {
        match platform_version.drive.methods.shielded.prove_notes_count {
            0 => self.prove_shielded_pool_notes_count_v0(pool_path, platform_version),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "prove_shielded_pool_notes_count".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}
