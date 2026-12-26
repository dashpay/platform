use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::version::PlatformVersion;
use drive::grovedb::Transaction;

impl<C: CoreRPCLike> Platform<C> {
    /// Only the first block of each `pooling_interval_ms` queues expired withdrawals again, like
    /// version 3.
    pub(super) fn rebroadcast_expired_withdrawal_documents_v4(
        &self,
        block_info: &BlockInfo,
        last_committed_platform_state: &PlatformState,
        block_platform_state: &PlatformState,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        if !Self::is_time_for_withdrawals(
            block_info,
            last_committed_platform_state,
            platform_version,
        ) {
            return Ok(());
        }
        self.rebroadcast_expired_withdrawal_documents_v3(
            block_info,
            block_platform_state,
            transaction,
            platform_version,
        )
    }
}
