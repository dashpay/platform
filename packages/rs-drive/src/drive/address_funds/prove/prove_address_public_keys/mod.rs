mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::address_funds::PlatformAddress;
use grovedb::TransactionArg;
use platform_version::version::PlatformVersion;

impl Drive {
    /// Proves the public keys stored for `addresses`: for each address, its stored key or
    /// that it has none.
    ///
    /// # Parameters
    /// - `addresses`: The addresses to prove the stored key of
    /// - `transaction`: The transaction argument used for the query.
    /// - `platform_version`: The version of the platform that determines the correct method version.
    ///
    /// # Returns
    /// - `Ok(Vec<u8>)`: The proof bytes.
    /// - `Err(DriveError::VersionNotActive)` before protocol version 16.
    /// - `Err(DriveError::UnknownVersionMismatch)` if the drive version does not match known versions.
    pub fn prove_address_public_keys<'a, I>(
        &self,
        addresses: I,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Error>
    where
        I: IntoIterator<Item = &'a PlatformAddress>,
    {
        match platform_version
            .drive
            .methods
            .address_funds
            .prove_address_public_keys
        {
            Some(0) => self.prove_address_public_keys_v0(addresses, transaction, platform_version),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "prove_address_public_keys".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "prove_address_public_keys".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
