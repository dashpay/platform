use crate::drive::credit_pools::epochs::epochs_root_tree_key_constants::KEY_ARCHIVE_FEE_POOL;
use crate::drive::credit_pools::pools_path;
use crate::drive::Drive;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::{Element, TransactionArg};

impl Drive {
    /// Creates the archive pool at zero without overwriting an existing balance.
    /// Genesis and the upgrade to protocol version 16 insert it in the same order
    /// so that the Pools tree has the same Merk shape on both paths.
    pub fn insert_archive_fee_pool(
        &self,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        self.grove_insert_if_not_exists(
            pools_path().as_slice().into(),
            KEY_ARCHIVE_FEE_POOL,
            Element::new_sum_item(0),
            transaction,
            None,
            &platform_version.drive,
        )?;
        Ok(())
    }
}
