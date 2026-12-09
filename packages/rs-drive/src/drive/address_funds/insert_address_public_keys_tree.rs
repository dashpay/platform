use crate::drive::address_funds::queries::ADDRESS_PUBLIC_KEYS_U8;
use crate::drive::Drive;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::{Element, TransactionArg};

impl Drive {
    /// Creates the tree of the public keys stored for addresses (protocol version 16) when it
    /// is missing: empty, under the address balances, beside the tree of the balances.
    ///
    /// CONSENSUS-CRITICAL: a chain born at protocol version 16 or later calls this from
    /// `create_initial_state_structure` v5 and a chain upgrading to 16 calls it on the first
    /// block of that version, so both build the same address balances Merk.
    pub fn insert_address_public_keys_tree(
        &self,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        self.grove_insert_if_not_exists(
            Drive::addresses_path().as_slice().into(),
            &[ADDRESS_PUBLIC_KEYS_U8],
            Element::empty_tree(),
            transaction,
            None,
            &platform_version.drive,
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::version::PlatformVersion;

    #[test]
    fn should_create_the_address_public_keys_tree_once_and_keep_it() {
        let platform_version = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(None);
        // Genesis at the latest version already made it; a second run changes nothing.
        let root_hash_before = drive
            .grove
            .root_hash(None, &platform_version.drive.grove_version)
            .unwrap()
            .expect("root hash");
        drive
            .insert_address_public_keys_tree(None, platform_version)
            .expect("expected to insert the address public keys tree");
        let root_hash_after = drive
            .grove
            .root_hash(None, &platform_version.drive.grove_version)
            .unwrap()
            .expect("root hash");
        assert_eq!(root_hash_before, root_hash_after);
        assert!(drive
            .fetch_address_public_keys(std::iter::empty(), None, platform_version)
            .expect("expected to read the stored keys")
            .is_empty());
    }
}
