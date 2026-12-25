use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::address_funds::{AddressPublicKey, PlatformAddress};
use dpp::version::PlatformVersion;
use grovedb::{Element, TransactionArg};
use std::collections::BTreeMap;

impl Drive {
    pub(in crate::drive::address_funds) fn fetch_address_public_keys_v0<'a, I>(
        &self,
        addresses: I,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<BTreeMap<PlatformAddress, AddressPublicKey>, Error>
    where
        I: IntoIterator<Item = &'a PlatformAddress>,
    {
        let path_query = Drive::public_keys_for_addresses_query(addresses);
        if path_query.query.query.items.is_empty() {
            return Ok(BTreeMap::new());
        }

        let mut drive_operations = vec![];
        let results = self.grove_get_path_query_with_optional(
            &path_query,
            transaction,
            &mut drive_operations,
            &platform_version.drive,
        )?;

        let mut public_keys = BTreeMap::new();
        for (_path, key_bytes, element) in results {
            let Some(element) = element else {
                continue;
            };
            let Element::Item(stored_bytes, _) = element else {
                return Err(Error::Drive(DriveError::CorruptedElementType(
                    "expected an item element for a stored address public key",
                )));
            };
            let address = PlatformAddress::from_bytes(&key_bytes)?;
            let public_key = AddressPublicKey::from_storage_bytes(&stored_bytes)?;
            public_keys.insert(address, public_key);
        }
        Ok(public_keys)
    }
}
