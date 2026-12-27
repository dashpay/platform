mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Store the reduced platform state in the replicated grovedb state (Misc tree)
    pub fn store_reduced_platform_state_bytes(
        &self,
        state_bytes: &[u8],
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        match platform_version
            .drive
            .methods
            .platform_state
            .store_reduced_platform_state_bytes
        {
            Some(0) => self.store_reduced_platform_state_bytes_v0(
                state_bytes,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "store_reduced_platform_state_bytes".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "store_reduced_platform_state_bytes".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
