//! Drive Initialization
//!
//! Version 7: version 6 plus the token marketplace escrow trees (protocol version 18).

use crate::drive::Drive;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Creates the initial state structure.
    pub(super) fn create_initial_state_structure_v7(
        &self,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        self.create_initial_state_structure_v6(transaction, platform_version)?;

        // Token marketplace escrow trees (protocol version 18): the BigSumTree under the Tokens
        // tree of the tokens open listings hold, and the SumTree under the prefunded specialized
        // balances of the credits open offers hold. Last, after everything version 6 builds, and
        // through the helper the upgrade to that version must use too, so a chain born at it and
        // one upgraded to it build byte-identical `[Tokens]` and `[PreFundedSpecializedBalances]`
        // subtrees.
        self.insert_token_order_escrow_trees(transaction, platform_version)?;

        Ok(())
    }
}
