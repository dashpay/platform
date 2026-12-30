//! Drive Initialization
//!
//! Version 5: version 4 plus the archive fee pool, emergency switches, the tree of
//! the public keys stored for platform addresses and the queue of time range windows
//! (protocol version 16).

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

        // The tree of the public keys stored for platform addresses (protocol version 16),
        // empty, beside the tree of the balances. Through the helper the upgrade to that
        // version uses too, so a chain born at it and one upgraded to it build the same
        // `[AddressBalances]` subtree.
        self.insert_address_public_keys_tree(transaction, platform_version)?;
        self.insert_archive_fee_pool(transaction, platform_version)?;

        // The queue of the windows of `timeRange` indexes with a `ttl` (protocol version
        // 16), empty, under `Misc`. Through the helper the upgrade to that version uses
        // too, last as there, so a chain born at it and one upgraded to it build the same
        // `[Misc]` subtree.
        self.insert_time_range_ttl_windows_tree(transaction, platform_version)?;

        Ok(())
    }
}
