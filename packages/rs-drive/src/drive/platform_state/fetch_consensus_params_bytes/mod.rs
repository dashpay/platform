mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Reads the consensus parameter record from auxiliary storage.
    ///
    /// # Parameters
    ///
    /// * `transaction` selects the transaction view, or committed state when absent.
    /// * `platform_version` selects the storage method.
    ///
    /// # Returns
    ///
    /// The serialized parameters, or `None` before the first record is committed.
    pub fn fetch_consensus_params_bytes(
        &self,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Option<Vec<u8>>, Error> {
        match platform_version
            .drive
            .methods
            .platform_state
            .fetch_consensus_params_bytes
        {
            0 => self.fetch_consensus_params_bytes_v0(transaction),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "fetch_consensus_params_bytes".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}
