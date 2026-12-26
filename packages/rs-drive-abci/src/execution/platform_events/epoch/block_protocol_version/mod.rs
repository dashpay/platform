mod v0;
mod v1;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::epoch_info::EpochInfo;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use dpp::version::{PlatformVersion, ProtocolVersion};
use drive::grovedb::Transaction;

impl<C> Platform<C> {
    /// The protocol version a block runs at.
    ///
    /// # Arguments
    ///
    /// * `epoch_info`: The epoch of the block.
    /// * `platform_state`: The state after the block before it.
    /// * `transaction`: The block's transaction.
    /// * `platform_version`: The version of the block before it.
    pub(in crate::execution) fn block_protocol_version(
        &self,
        epoch_info: &EpochInfo,
        platform_state: &PlatformState,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<ProtocolVersion, Error> {
        match platform_version
            .drive_abci
            .methods
            .epoch
            .block_protocol_version
        {
            0 => Ok(self.block_protocol_version_v0(epoch_info, platform_state)),
            1 => self.block_protocol_version_v1(platform_state, transaction, platform_version),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "block_protocol_version".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}
