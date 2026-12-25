use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::block_proposal;
use crate::platform_types::epoch_info::v0::EpochInfoV0;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use dpp::version::PlatformVersion;
use drive::drive::system::block_schedule::BlockSchedule;
use drive::grovedb::Transaction;

impl<C> Platform<C> {
    /// The epoch of a block that was ordered before the two blocks below it ran: the one that the
    /// time of the block three heights below falls into, and never an earlier one than that of
    /// the block before it. As long as that block recorded no time, the epoch does not change.
    pub(super) fn gather_epoch_info_v1(
        &self,
        block_proposal: &block_proposal::v0::BlockProposal,
        transaction: &Transaction,
        platform_state: &PlatformState,
        platform_version: &PlatformVersion,
    ) -> Result<EpochInfoV0, Error> {
        if platform_state.last_committed_block_info().is_none() {
            return Ok(EpochInfoV0::default());
        }
        let schedule = self
            .drive
            .fetch_block_schedule(Some(transaction), platform_version)?;
        let Some(BlockSchedule::V0(schedule)) = schedule else {
            return Err(Error::Execution(ExecutionError::CorruptedDriveResponse(
                "the last block recorded no schedule".to_string(),
            )));
        };
        let previous = platform_state.last_committed_block_epoch().index;
        let current = match schedule.settling_block_time_ms() {
            None => previous,
            Some(settling_time_ms) => {
                let genesis_time_ms = self.get_genesis_time(
                    block_proposal.height,
                    block_proposal.block_time_ms,
                    transaction,
                    platform_version,
                )?;
                let epoch_time_s = self.config.execution.epoch_time_length_s;
                // Only the index counts, so the time before does not matter.
                EpochInfoV0::calculate(
                    genesis_time_ms,
                    settling_time_ms,
                    Some(settling_time_ms),
                    epoch_time_s,
                )?
                .current_epoch_index
                .max(previous)
            }
        };
        let is_epoch_change = current > previous;
        Ok(EpochInfoV0 {
            current_epoch_index: current,
            previous_epoch_index: is_epoch_change.then_some(previous),
            is_epoch_change,
        })
    }
}
