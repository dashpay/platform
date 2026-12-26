use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;

impl<C: CoreRPCLike> Platform<C> {
    /// Only the first block of each `pooling_interval_ms` pools withdrawals, like version 3. The
    /// others read what is new in Dash Core.
    pub(super) fn pool_withdrawals_into_transactions_queue_v4(
        &self,
        block_info: &BlockInfo,
        last_committed_platform_state: &PlatformState,
        block_platform_state: &PlatformState,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        if !Self::is_time_for_withdrawals(
            block_info,
            last_committed_platform_state,
            platform_version,
        ) {
            return self.scan_core_blocks_for_withdrawals(
                block_info,
                transaction,
                platform_version,
            );
        }
        self.pool_withdrawals_into_transactions_queue_v3(
            block_info,
            block_platform_state,
            transaction,
            platform_version,
        )
    }
}
