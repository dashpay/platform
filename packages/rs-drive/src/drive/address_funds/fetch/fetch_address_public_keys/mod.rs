mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::address_funds::{AddressPublicKey, PlatformAddress};
use grovedb::TransactionArg;
use platform_version::version::PlatformVersion;
use std::collections::BTreeMap;

impl Drive {
    /// Fetches the public keys stored for `addresses`.
    ///
    /// # Parameters
    /// - `addresses`: The addresses to read the stored key of
    /// - `transaction`: The transaction to read in.
    /// - `platform_version`: The platform version to select the correct function version to run.
    ///
    /// # Returns
    /// - `Ok(BTreeMap)` - The stored key of each address that has one. An address with no
    ///   stored key is absent from the map.
    /// - `Err(DriveError::VersionNotActive)` before protocol version 16.
    /// - `Err(DriveError::UnknownVersionMismatch)` if the drive version does not match known versions.
    pub fn fetch_address_public_keys<'a, I>(
        &self,
        addresses: I,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<BTreeMap<PlatformAddress, AddressPublicKey>, Error>
    where
        I: IntoIterator<Item = &'a PlatformAddress>,
    {
        match platform_version
            .drive
            .methods
            .address_funds
            .fetch_address_public_keys
        {
            Some(0) => self.fetch_address_public_keys_v0(addresses, transaction, platform_version),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "fetch_address_public_keys".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "fetch_address_public_keys".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
