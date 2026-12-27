mod v0;
mod v1;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::validator_set_rotation::ValidatorSetRotation;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use dpp::version::PlatformVersion;
use drive::grovedb::Transaction;

impl<C> Platform<C> {
    /// Decides whether the block hands the chain over to another quorum (protocol version 17), and
    /// records the one it hands over to in the block's state. The committed state, the quorums of the
    /// block's state and the proposer decide it, no state transition does, so the block knows it
    /// before the first one: the seed of a block that hands over would have to be made by a quorum
    /// that is no longer the chain's, so such a block takes no random request. `validator_set_update`
    /// announces this very decision at the end of the block.
    ///
    /// Called once the masternode list and the quorums of the block's state are up to date, which
    /// nothing after changes. From protocol version 18 on the schedule has the decision, which was made
    /// two blocks below.
    ///
    /// # Parameters
    /// - `proposer_pro_tx_hash`: the block's proposer.
    /// - `platform_state`: the committed state.
    /// - `block_platform_state`: the block's state.
    /// - `transaction`: the block's transaction.
    /// - `platform_version`: selects the method version; `None` before protocol version 17.
    ///
    /// # Returns
    /// The decision; `None` where the method is not active.
    pub(in crate::execution) fn decide_validator_set_rotation(
        &self,
        proposer_pro_tx_hash: [u8; 32],
        platform_state: &PlatformState,
        block_platform_state: &mut PlatformState,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<Option<ValidatorSetRotation>, Error> {
        match platform_version
            .drive_abci
            .methods
            .block_start
            .decide_validator_set_rotation
        {
            None => Ok(None),
            Some(0) => v0::decide_validator_set_rotation_v0(
                proposer_pro_tx_hash,
                platform_state,
                block_platform_state,
            )
            .map(Some),
            Some(1) => self
                .decide_validator_set_rotation_v1(
                    block_platform_state,
                    transaction,
                    platform_version,
                )
                .map(Some),
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "decide_validator_set_rotation".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}

#[cfg(test)]
mod tests;
