mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Reads the most recent anchor recorded for a shielded pool, the credit pool or a token's.
    /// The read is not billed.
    ///
    /// # Parameters
    /// * `anchors_by_height_path`: The path of the pool's anchors-by-height tree.
    /// * `transaction`: The GroveDB transaction; `None` reads the committed state.
    /// * `platform_version`: The platform version selecting the method's generation.
    ///
    /// # Returns
    /// * `Ok(Some([u8; 32]))`: The anchor recorded at the highest block.
    /// * `Ok(None)`: When the pool has recorded no anchor yet.
    /// * `Err(Error)` when the method version is unknown, the read fails or the entry is not an
    ///   anchor.
    pub fn read_latest_recorded_shielded_pool_anchor(
        &self,
        anchors_by_height_path: Vec<Vec<u8>>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Option<[u8; 32]>, Error> {
        match platform_version
            .drive
            .methods
            .shielded
            .read_latest_recorded_anchor
        {
            0 => self.read_latest_recorded_shielded_pool_anchor_v0(
                anchors_by_height_path,
                transaction,
                platform_version,
            ),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "read_latest_recorded_shielded_pool_anchor".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}
