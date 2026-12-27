use crate::drive::identity::withdrawals::withdrawal_flow_expiration::v1::start_of_stretch;
use crate::drive::Drive;
use crate::error::Error;
use dpp::block::block_info::BlockInfo;
use grovedb::TransactionArg;
use platform_version::version::PlatformVersion;

impl Drive {
    /// Records the total like generation 0, but only once in each stretch of time, for blocks that
    /// come several times a second. What changes later in the stretch is recorded by the first block
    /// after it, and what enters and leaves in the meantime is counted from the entry that is there.
    pub(super) fn record_total_credits_history_v1(
        &self,
        block_info: &BlockInfo,
        prune_limit: u16,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let start_ms = start_of_stretch(block_info.time_ms, platform_version);
        let last = self.fetch_last_recorded_total_credits(transaction, platform_version)?;
        if last.is_some_and(|last| last.time_ms >= start_ms) {
            return Ok(());
        }
        self.record_total_credits_history_v0(block_info, prune_limit, transaction, platform_version)
    }
}

#[cfg(test)]
mod tests {
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::block::block_info::BlockInfo;
    use dpp::version::PlatformVersion;

    #[test]
    fn should_record_the_total_once_in_a_stretch_of_time() {
        let drive = setup_drive_with_initial_state_structure(None);
        let version = PlatformVersion::latest();
        let minute = 60_000;
        let mut recorded = Vec::new();
        for time_ms in [5, 6, 9, 10, 11, 25].map(|number| number * minute) {
            let block = BlockInfo {
                time_ms,
                ..Default::default()
            };
            drive.add_to_system_credits(1, None, version).unwrap();
            drive
                .record_total_credits_history(&block, 64, None, version)
                .unwrap();
            let last = drive.fetch_last_recorded_total_credits(None, version);
            let last = last.unwrap().expect("an entry");
            recorded.push((last.time_ms / minute, last.total_credits));
        }
        assert_eq!(
            recorded,
            [(5, 1), (5, 1), (5, 1), (10, 4), (10, 4), (25, 6)]
        );
    }
}
