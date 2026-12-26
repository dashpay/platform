use crate::error::Error;
use crate::platform_types::epoch_info::v0::EpochInfoV0;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use dpp::block::epoch::EpochIndex;
use drive::drive::system::block_schedule::BLOCK_SCHEDULE_LAG;

impl<C> Platform<C> {
    /// The index of the epoch that a time falls into.
    pub(super) fn epoch_index_of(
        &self,
        genesis_time_ms: u64,
        time_ms: u64,
    ) -> Result<EpochIndex, Error> {
        let epoch_time_s = self.config.execution.epoch_time_length_s;
        epoch_index_at(genesis_time_ms, time_ms, epoch_time_s)
    }

    /// Whether the epochs of this chain can have been so long. A node with another length than the
    /// others would run a block differently one day, long after somebody set it.
    ///
    /// The epoch of the last block has to be the one that its start falls into. Nothing can be told
    /// in the first one, nor right after an epoch began: from protocol version 18 on a block can
    /// have an earlier epoch than its time says, for the lag of the schedule.
    pub fn is_epoch_length_possible(&self, epoch_time_length_s: u64) -> Result<bool, Error> {
        let state = self.state.load();
        let Some(genesis_time_ms) = self.drive.get_genesis_time(None)? else {
            return Ok(true);
        };
        if state.last_committed_block_info().is_none() {
            return Ok(true);
        }
        let platform_version = state.current_platform_version()?;
        let epoch = state.last_committed_block_epoch();
        let start_ms = self
            .drive
            .get_epoch_start_time(&epoch, None, platform_version)?;
        let Some(start_ms) = start_ms else {
            return Ok(true);
        };
        let start_height =
            self.drive
                .get_epoch_start_block_height(&epoch, None, platform_version)?;
        let by_time = epoch_index_at(genesis_time_ms, start_ms, epoch_time_length_s)?;
        let is_settled =
            state.last_committed_block_height() >= start_height + BLOCK_SCHEDULE_LAG as u64;
        Ok(by_time == epoch.index || by_time > epoch.index && !is_settled)
    }
}

fn epoch_index_at(
    genesis_time_ms: u64,
    time_ms: u64,
    epoch_time_length_s: u64,
) -> Result<EpochIndex, Error> {
    // Only the index counts, so the time before does not matter.
    let epoch =
        EpochInfoV0::calculate(genesis_time_ms, time_ms, Some(time_ms), epoch_time_length_s)?;
    Ok(epoch.current_epoch_index)
}
