mod v0;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use dpp::block::block_info::BlockInfo;
use dpp::version::PlatformVersion;
use drive::grovedb::Transaction;

impl<C> Platform<C> {
    /// Records the time of the block, from which the epoch of the block three heights above it
    /// follows.
    ///
    /// Not active before protocol version 18: the call returns without reading or writing
    /// anything.
    pub(in crate::execution) fn record_block_time(
        &self,
        block_info: &BlockInfo,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        match platform_version.drive_abci.methods.epoch.record_block_time {
            None => Ok(()),
            Some(0) => self.record_block_time_v0(block_info, transaction, platform_version),
            Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "record_block_time".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}
