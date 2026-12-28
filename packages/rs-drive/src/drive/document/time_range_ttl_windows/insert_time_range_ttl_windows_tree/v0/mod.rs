use crate::drive::document::time_range_ttl_windows::paths::TIME_RANGE_TTL_WINDOWS_KEY;
use crate::drive::system::misc_path;
use crate::drive::Drive;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::{Element, TransactionArg};

impl Drive {
    #[inline(always)]
    pub(super) fn insert_time_range_ttl_windows_tree_v0(
        &self,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        // No storage flags: the tree is system structure, and every entry under it is
        // flagless.
        self.grove_insert_if_not_exists(
            (&misc_path()).into(),
            TIME_RANGE_TTL_WINDOWS_KEY,
            Element::empty_tree(),
            transaction,
            None,
            &platform_version.drive,
        )?;
        Ok(())
    }
}
