mod v0;

use crate::drive::system::block_schedule::ValidatorTerms;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Writes the validators of a block and of the next ones, in place of what the block before it wrote.
    ///
    /// # Parameters
    /// - `terms`: the terms.
    /// - `transaction`: the block's transaction.
    /// - `platform_version`: the platform version.
    pub fn store_validator_terms(
        &self,
        terms: &ValidatorTerms,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        match platform_version
            .drive
            .methods
            .platform_system
            .store_validator_terms
        {
            Some(0) => self.store_validator_terms_v0(terms, transaction, platform_version),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "store_validator_terms".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "store_validator_terms".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
