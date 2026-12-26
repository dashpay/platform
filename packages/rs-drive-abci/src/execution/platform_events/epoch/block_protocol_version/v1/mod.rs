use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use dpp::version::{PlatformVersion, ProtocolVersion};
use drive::drive::system::block_schedule::BlockSchedule;
use drive::grovedb::Transaction;

impl<C> Platform<C> {
    /// The version that was settled for the block three heights below it. The first block of a
    /// chain has none and runs at the version that the chain starts with.
    pub(super) fn block_protocol_version_v1(
        &self,
        platform_state: &PlatformState,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<ProtocolVersion, Error> {
        let schedule = match platform_state.last_committed_block_info() {
            Some(_) => self
                .drive
                .fetch_block_schedule(Some(transaction), platform_version)?,
            None => None,
        };
        Ok(match schedule {
            Some(BlockSchedule::V0(schedule)) => schedule.rules[1].protocol_version,
            None => platform_state.current_protocol_version_in_consensus(),
        })
    }
}
