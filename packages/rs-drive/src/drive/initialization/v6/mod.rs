//! Drive Initialization
//!
//! Version 6: version 5 plus the smart contracts tree (protocol version 17).

use crate::drive::Drive;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Creates the initial state structure.
    pub(super) fn create_initial_state_structure_v6(
        &self,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        self.create_initial_state_structure_v5(transaction, platform_version)?;

        // Through the helper the upgrade to that version uses too, so a chain born at it and
        // one upgraded to it build the same `[SmartContracts]` subtree.
        self.insert_smart_contracts_tree(transaction, platform_version)
    }
}
