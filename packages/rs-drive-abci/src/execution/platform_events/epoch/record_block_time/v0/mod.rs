use crate::error::Error;
use crate::platform_types::platform::Platform;
use dpp::block::block_info::BlockInfo;
use dpp::version::PlatformVersion;
use drive::drive::system::block_schedule::{BlockSchedule, BlockScheduleV0};
use drive::grovedb::Transaction;

impl<C> Platform<C> {
    pub(super) fn record_block_time_v0(
        &self,
        block_info: &BlockInfo,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let schedule = self
            .drive
            .fetch_block_schedule(Some(transaction), platform_version)?;
        let mut schedule = match schedule {
            Some(BlockSchedule::V0(schedule)) => schedule,
            None => BlockScheduleV0::default(),
        };
        schedule.push_block_time(block_info.time_ms);
        self.drive
            .store_block_schedule(
                &BlockSchedule::V0(schedule),
                Some(transaction),
                platform_version,
            )
            .map_err(Error::Drive)
    }
}
