use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::version::PlatformVersion;
use drive::grovedb::Transaction;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    #[inline(always)]
    pub(super) fn drain_expired_time_range_windows_v0(
        &self,
        block_info: &BlockInfo,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let max_operations = platform_version
            .system_limits
            .max_time_range_ttl_drops_per_block
            .ok_or(Error::Execution(ExecutionError::CorruptedCodeExecution(
                "a protocol version that removes expired time range windows after a block \
                 sets how many it removes",
            )))?;
        let drained = self.drive.drain_due_time_range_windows(
            block_info,
            max_operations,
            Some(transaction),
            platform_version,
        )?;
        if drained.dropped_trees > 0 || drained.removed_entries > 0 || drained.orphaned_entries > 0
        {
            tracing::debug!(
                height = block_info.height,
                dropped_trees = drained.dropped_trees,
                removed_entries = drained.removed_entries,
                orphaned_entries = drained.orphaned_entries,
                "expired time range windows removed"
            );
        }
        Ok(())
    }
}
