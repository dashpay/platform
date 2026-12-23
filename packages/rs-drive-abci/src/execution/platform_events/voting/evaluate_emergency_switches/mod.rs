mod v0;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Advances every emergency switch from the share of the evonodes that have it flipped,
    /// once per block: a share that reaches a pause tier pauses the feature the switch gates,
    /// and the off share turns it off. A status that changes is written to Drive and to the
    /// block's platform state, where the block's withdrawal steps and state transitions, and
    /// every check tx after the block, read it.
    ///
    /// Not active before protocol version 16, where no switch exists: the call returns
    /// without reading or writing anything.
    ///
    /// # Parameters
    /// - `block_platform_state`: the block's platform state, with the block's masternode list.
    /// - `block_info`: the block.
    /// - `transaction`: the block's transaction.
    /// - `platform_version`: the platform version.
    pub(in crate::execution) fn evaluate_emergency_switches(
        &self,
        block_platform_state: &mut PlatformState,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        match platform_version
            .drive_abci
            .methods
            .voting
            .evaluate_emergency_switches
        {
            None => Ok(()),
            Some(0) => self.evaluate_emergency_switches_v0(
                block_platform_state,
                block_info,
                transaction,
                platform_version,
            ),
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "evaluate_emergency_switches".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}
