mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::version::PlatformVersion;

impl Drive {
    /// Proves which of `nullifiers` are spent in a shielded pool, the credit pool or a token's.
    /// `Drive::verify_shielded_nullifiers` checks the proof of the credit pool, and
    /// `Drive::verify_token_shielded_pool_nullifiers` that of a token's.
    ///
    /// # Parameters
    /// * `nullifiers_path`: The path of the pool's nullifiers tree.
    /// * `nullifiers`: The nullifiers to prove spent or unspent.
    /// * `platform_version`: The platform version selecting the method's generation.
    ///
    /// # Returns
    /// * `Ok(Vec<u8>)`: The proof, of committed state. It proves a pool that does not exist
    ///   absent.
    /// * `Err(Error)` when the method version is unknown, there are more than 65,535 nullifiers
    ///   or the proof fails.
    pub fn prove_shielded_pool_nullifiers(
        &self,
        nullifiers_path: Vec<Vec<u8>>,
        nullifiers: &[[u8; 32]],
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Error> {
        match platform_version.drive.methods.shielded.prove_nullifiers {
            0 => self.prove_shielded_pool_nullifiers_v0(
                nullifiers_path,
                nullifiers,
                platform_version,
            ),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "prove_shielded_pool_nullifiers".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}
