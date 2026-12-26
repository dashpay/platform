mod v0;

use crate::drive::system::block_schedule::ValidatorTerms;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Reads the validators of the last block and of the next ones.
    ///
    /// # Parameters
    /// - `transaction`: the transaction to read in; in a block, the block's transaction.
    /// - `platform_version`: the platform version.
    ///
    /// # Returns
    /// The terms, or `None` before a block wrote them.
    pub fn fetch_validator_terms(
        &self,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ValidatorTerms>, Error> {
        match platform_version
            .drive
            .methods
            .platform_system
            .fetch_validator_terms
        {
            Some(0) => self.fetch_validator_terms_v0(transaction, platform_version),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "fetch_validator_terms".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "fetch_validator_terms".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
