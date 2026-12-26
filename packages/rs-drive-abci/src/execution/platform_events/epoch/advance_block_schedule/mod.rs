mod v0;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use dpp::block::block_info::BlockInfo;
use dpp::version::PlatformVersion;
use drive::grovedb::Transaction;

impl<C> Platform<C> {
    /// Settles what holds for the block three heights above this one: its protocol version, its
    /// consensus parameters, its validators and whether it is ordered ahead. Records the time of
    /// this block, from which the epoch of that one follows.
    ///
    /// Not active before protocol version 18: the call returns without reading or writing
    /// anything.
    ///
    /// # Arguments
    ///
    /// * `block_info`: The block.
    /// * `proposer_pro_tx_hash`: Its proposer.
    /// * `last_committed_platform_state`: The state after the block before it.
    /// * `block_platform_state`: The state after the block.
    /// * `transaction`: The block's transaction.
    /// * `platform_version`: The version the block runs at.
    pub(in crate::execution) fn advance_block_schedule(
        &self,
        block_info: &BlockInfo,
        proposer_pro_tx_hash: [u8; 32],
        last_committed_platform_state: &PlatformState,
        block_platform_state: &PlatformState,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        match platform_version
            .drive_abci
            .methods
            .epoch
            .advance_block_schedule
        {
            None => Ok(()),
            Some(0) => self.advance_block_schedule_v0(
                block_info,
                proposer_pro_tx_hash,
                last_committed_platform_state,
                block_platform_state,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "advance_block_schedule".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}
