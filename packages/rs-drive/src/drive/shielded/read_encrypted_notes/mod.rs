mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::state_transition_action::shielded::ShieldedActionNote;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Reads a page of the notes of a shielded pool, the credit pool or a token's, in the order
    /// they were appended. The read is not billed.
    ///
    /// # Parameters
    /// * `pool_path`: The path of the pool.
    /// * `start_index`: The position of the page's first note.
    /// * `limit`: The most notes to read.
    /// * `transaction`: The GroveDB transaction; `None` reads the committed state.
    /// * `platform_version`: The platform version selecting the method's generation.
    ///
    /// # Returns
    /// * `Ok(Vec<ShieldedActionNote>)`: The notes from `start_index` on, none when the pool has
    ///   not reached that position. An item too short to be a note ends the page before it.
    /// * `Err(Error)` when the method version is unknown, there is no such pool or the read
    ///   fails.
    pub fn read_shielded_pool_encrypted_notes(
        &self,
        pool_path: &[Vec<u8>],
        start_index: u64,
        limit: u16,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<ShieldedActionNote>, Error> {
        match platform_version.drive.methods.shielded.read_encrypted_notes {
            0 => self.read_shielded_pool_encrypted_notes_v0(
                pool_path,
                start_index,
                limit,
                transaction,
                platform_version,
            ),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "read_shielded_pool_encrypted_notes".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}
