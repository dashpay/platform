use crate::error::Error;
use crate::platform_types::epoch_info::v0::EpochInfoV0;
use crate::platform_types::platform::Platform;
use dpp::block::epoch::EpochIndex;

impl<C> Platform<C> {
    /// The index of the epoch that a time falls into.
    pub(super) fn epoch_index_of(
        &self,
        genesis_time_ms: u64,
        time_ms: u64,
    ) -> Result<EpochIndex, Error> {
        let epoch_time_s = self.config.execution.epoch_time_length_s;
        // Only the index counts, so the time before does not matter.
        let epoch = EpochInfoV0::calculate(genesis_time_ms, time_ms, Some(time_ms), epoch_time_s)?;
        Ok(epoch.current_epoch_index)
    }
}
