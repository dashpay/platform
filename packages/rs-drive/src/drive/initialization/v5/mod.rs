//! Drive Initialization
//!
//! Version 5: version 4 plus the emergency switches branch of the votes tree (protocol version
//! 16).

use crate::drive::Drive;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Creates the initial state structure.
    pub(super) fn create_initial_state_structure_v5(
        &self,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        self.create_initial_state_structure_v4(transaction, platform_version)?;

        // The emergency switches branch of the votes tree (protocol version 16): the statuses
        // and the flips trees, empty. Through the helper the upgrade to that version uses too,
        // so a chain born at it and one upgraded to it build the same `[Votes]` subtree.
        self.insert_emergency_switch_trees(transaction, platform_version)?;

        Ok(())
    }
}
