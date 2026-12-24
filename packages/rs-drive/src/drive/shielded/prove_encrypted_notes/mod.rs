mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::version::PlatformVersion;
use std::ops::RangeInclusive;

impl Drive {
    /// Proves the notes at `positions` of a shielded pool, the credit pool or a token's, and with
    /// them the pool's number of notes. `Drive::verify_shielded_encrypted_notes` checks the proof
    /// of the credit pool, and `Drive::verify_token_shielded_pool_encrypted_notes` that of a
    /// token's.
    ///
    /// # Parameters
    /// * `pool_path`: The path of the pool.
    /// * `positions`: The positions of the notes to prove, which may run past the last note.
    /// * `platform_version`: The platform version selecting the method's generation.
    ///
    /// # Returns
    /// * `Ok(Vec<u8>)`: The proof, of committed state. It proves a pool that does not exist
    ///   absent.
    /// * `Err(Error)` when the method version is unknown or the proof fails.
    pub fn prove_shielded_pool_encrypted_notes(
        &self,
        pool_path: Vec<Vec<u8>>,
        positions: RangeInclusive<u64>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Error> {
        match platform_version
            .drive
            .methods
            .shielded
            .prove_encrypted_notes
        {
            0 => {
                self.prove_shielded_pool_encrypted_notes_v0(pool_path, positions, platform_version)
            }
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "prove_shielded_pool_encrypted_notes".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}
