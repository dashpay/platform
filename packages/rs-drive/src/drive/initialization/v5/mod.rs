//! Drive Initialization
//!
//! Version 5: version 4 plus the emergency switches branch of the votes tree and the tree of
//! the public keys stored for platform addresses (protocol version 16), and, on a chain born at
//! the token marketplace's version (17) or later, the marketplace's escrow trees.

use crate::drive::Drive;
use crate::error::Error;
use dpp::version::feature_initial_protocol_versions::TOKEN_MARKETPLACE_INITIAL_PROTOCOL_VERSION;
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

        // Token marketplace escrow trees (protocol version 17): the BigSumTree under the Tokens
        // tree of the tokens open listings hold, and the SumTree under the prefunded specialized
        // balances of the credits open offers hold. Chain-creation content, so it compares the
        // chain's initial protocol version: a chain born at 16 has none, as protocol version 16
        // holds no marketplace. Last, after everything else, and through the helper the upgrade
        // to the marketplace's version must use too, so a chain born at it and one upgraded to it
        // build byte-identical `[Tokens]` and `[PreFundedSpecializedBalances]` subtrees.
        if platform_version.protocol_version >= TOKEN_MARKETPLACE_INITIAL_PROTOCOL_VERSION {
            self.insert_token_order_escrow_trees(transaction, platform_version)?;
        }

        Ok(())
    }
}
