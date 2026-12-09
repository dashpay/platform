//! Drive Initialization
//!
//! Version 6: version 5 plus the token marketplace escrow trees (protocol version 17).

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

        // Token marketplace escrow trees (protocol version 17): the BigSumTree under the Tokens
        // tree of the tokens open listings hold, and the SumTree under the prefunded specialized
        // balances of the credits open offers hold. Last, after everything version 5 builds, and
        // through the helper the upgrade to that version must use too, so a chain born at it and
        // one upgraded to it build byte-identical `[Tokens]` and `[PreFundedSpecializedBalances]`
        // subtrees.
        self.insert_token_order_escrow_trees(transaction, platform_version)?;

        Ok(())
    }
}
