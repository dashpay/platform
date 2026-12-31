mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Reads the anchors a shielded pool keeps, the credit pool or a token's, up to `limit` of
    /// them. The read is not billed.
    ///
    /// # Parameters
    /// * `anchors_path`: The path of the pool's anchors tree.
    /// * `limit`: The most anchors to read.
    /// * `transaction`: The GroveDB transaction; `None` reads the committed state.
    /// * `platform_version`: The platform version selecting the method's generation.
    ///
    /// # Returns
    /// * `Ok(Vec<Vec<u8>>)`: The anchors in ascending byte order, which is not the order they
    ///   were recorded in.
    /// * `Err(Error)` when the method version is unknown or the read fails.
    pub fn read_shielded_pool_anchors(
        &self,
        anchors_path: Vec<Vec<u8>>,
        limit: u16,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<Vec<u8>>, Error> {
        match platform_version.drive.methods.shielded.read_anchors {
            0 => self.read_shielded_pool_anchors_v0(
                anchors_path,
                limit,
                transaction,
                platform_version,
            ),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "read_shielded_pool_anchors".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}
