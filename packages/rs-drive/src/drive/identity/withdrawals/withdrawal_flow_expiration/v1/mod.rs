use crate::drive::Drive;
use crate::error::Error;
use dpp::prelude::TimestampMillis;
use grovedb::TransactionArg;
use platform_version::version::PlatformVersion;

impl Drive {
    /// What lies between two recorded totals has one entry, or two when a stretch of time ends in
    /// between. The limit starts from a recorded total and adds what came after it, for which it
    /// asks for keys later than that of the total plus `counted_for_ms`. So the key is
    ///
    /// * just above that of the last total, when that is of the same stretch;
    /// * otherwise the start of the stretch, which is later than the last total and not later than
    ///   the next one: that one contains what came before it.
    ///
    /// What enters near the end of a stretch counts for up to one stretch less than
    /// `counted_for_ms`. That is no loss as long as the limit starts from a total that is younger,
    /// which it does unless there was no block for most of an hour.
    pub(super) fn withdrawal_flow_expiration_v1(
        &self,
        block_time_ms: TimestampMillis,
        counted_for_ms: TimestampMillis,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<TimestampMillis, Error> {
        let start_ms = start_of_stretch(block_time_ms, platform_version);
        let last = self.fetch_last_recorded_total_credits(transaction, platform_version)?;
        let from_ms = match last {
            Some(last) if last.time_ms >= start_ms => last.time_ms.saturating_add(1),
            _ => start_ms,
        };
        Ok(from_ms.saturating_add(counted_for_ms))
    }
}

/// The start of the stretch of time that a block lies in. Totals are recorded once in each.
pub(in crate::drive::identity::withdrawals) fn start_of_stretch(
    block_time_ms: TimestampMillis,
    platform_version: &PlatformVersion,
) -> TimestampMillis {
    let interval_ms = platform_version
        .drive_abci
        .validation_and_processing
        .event_constants
        .block_mark_interval_ms;
    block_time_ms - block_time_ms.checked_rem(interval_ms).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use crate::drive::identity::withdrawals::paths::get_withdrawal_credit_inflows_sum_tree_path_vec;
    use crate::drive::Drive;
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::block::block_info::BlockInfo;
    use dpp::version::PlatformVersion;
    use grovedb::query_result_type::QueryResultType;
    use grovedb::{PathQuery, Query};

    const HOUR_MS: u64 = 3_600_000;
    const T0: u64 = 1_000 * 24 * HOUR_MS;

    /// Lets a block mint credits, and record what Platform holds after it.
    fn run_block(drive: &Drive, version: &PlatformVersion, time_ms: u64, minted: u64) {
        let block = BlockInfo {
            time_ms,
            ..Default::default()
        };
        drive
            .add_to_system_credits(minted, None, version)
            .expect("expected to mint");
        drive
            .record_credit_inflow(minted, &block, None, version)
            .expect("expected to record the inflow");
        drive
            .record_total_credits_history(&block, 64, None, version)
            .expect("expected to record the total");
    }

    fn limit(drive: &Drive, version: &PlatformVersion, time_ms: u64) -> u64 {
        let block = BlockInfo {
            time_ms,
            ..Default::default()
        };
        drive
            .calculate_current_withdrawal_limit(&block, None, version)
            .expect("expected a limit")
            .daily_maximum
    }

    /// The version before gives the exact limit. The new one starts from a total that is up to a
    /// stretch older and adds all that came since. So when each block mints the same, the two
    /// differ by the share of what lies in between, and never by an amount that is counted twice
    /// or not at all.
    #[test]
    fn should_count_what_came_after_the_total_exactly_once() {
        let new = PlatformVersion::latest();
        let old = PlatformVersion::get(17).unwrap();
        let mut limits = Vec::new();
        for version in [new, old] {
            let drive = setup_drive_with_initial_state_structure(None);
            // So much that the percentage is above the least limit.
            run_block(&drive, version, T0, 100_000_000_000_000_000);
            // Every 7 minutes, so the stretches begin at other times than the blocks.
            let blocks = (1..=300).map(|number| T0 + number * 7 * 60_000);
            let of_version: Vec<_> = blocks
                .map(|time_ms| {
                    run_block(&drive, version, time_ms, 1_000_000_000_000);
                    limit(&drive, version, time_ms)
                })
                .collect();
            limits.push(of_version);
        }
        let percent = u64::from(new.system_limits.daily_withdrawal_limit_percent.unwrap());
        let minted = 1_000_000_000_000;
        for (number, (new, old)) in limits[0].iter().zip(&limits[1]).enumerate() {
            // An older total: what came in between counts in full and not by its percentage.
            let difference = new.checked_sub(*old).expect("never less");
            let blocks = difference / (minted / 100 * (100 - percent));
            assert!(blocks <= 2, "block {number}: {new} and {old}");
            assert_eq!(difference, blocks * (minted / 100 * (100 - percent)));
        }
        assert!(limits[0]
            .iter()
            .zip(&limits[1])
            .any(|(new, old)| new != old));
    }

    #[test]
    fn should_keep_few_entries_however_fast_blocks_come() {
        let version = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(None);
        for number in 0..400 {
            run_block(&drive, version, T0 + number * 10_000, 1_000);
        }
        let query = PathQuery::new_unsized(
            get_withdrawal_credit_inflows_sum_tree_path_vec(),
            Query::new_range_full(),
        );
        let (entries, _) = drive
            .grove_get_raw_path_query(
                &query,
                None,
                QueryResultType::QueryKeyElementPairResultType,
                &mut vec![],
                &version.drive,
            )
            .unwrap();
        // 66 minutes are seven stretches.
        assert!(entries.len() <= 14, "{}", entries.len());
    }
}
