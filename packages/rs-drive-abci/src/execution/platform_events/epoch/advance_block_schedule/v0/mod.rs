#[cfg(test)]
mod tests;
mod validators;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use dpp::block::block_info::BlockInfo;
use dpp::version::PlatformVersion;
use drive::drive::system::block_schedule::{
    BlockMarkV0, BlockMarks, BlockRulesV0, BlockSchedule, BlockScheduleV0, ValidatorTerms,
    BLOCK_SCHEDULE_LAG,
};
use drive::grovedb::Transaction;

/// The number of a chain's first term.
const FIRST_TERM: u64 = 1;

impl<C> Platform<C> {
    pub(super) fn advance_block_schedule_v0(
        &self,
        block_info: &BlockInfo,
        proposer_pro_tx_hash: [u8; 32],
        last_committed_platform_state: &PlatformState,
        block_platform_state: &PlatformState,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let schedule = self
            .drive
            .fetch_block_schedule(Some(transaction), platform_version)?;
        let is_ahead = platform_version
            .consensus
            .ordering
            .is_some_and(|ordering| ordering.is_ahead);
        let protocol_version = platform_version.protocol_version;

        let Some(BlockSchedule::V0(mut schedule)) = schedule else {
            // The quorum that signs this block goes on, so that the next block has the validators
            // that its order was made for.
            let quorum_hash = last_committed_platform_state.current_validator_set_quorum_hash();
            let quorum = [block_platform_state, last_committed_platform_state]
                .into_iter()
                .find_map(|state| state.validator_sets().get(&quorum_hash));
            let quorum = quorum.ok_or_else(|| {
                Error::Execution(ExecutionError::CorruptedCachedState(format!(
                    "the current quorum {quorum_hash} is unknown at the start of the schedule"
                )))
            })?;
            let next = BlockRulesV0 {
                protocol_version,
                params_version: protocol_version,
                term: FIRST_TERM,
                ordered_from: ordered_from(is_ahead, block_info),
            };
            let this = BlockRulesV0 {
                protocol_version,
                ..Default::default()
            };
            let schedule = BlockScheduleV0 {
                block_times_ms: vec![block_info.time_ms],
                rules: [this, next.clone(), next.clone(), next],
                term_since_ms: block_info.time_ms,
            };
            self.mark_block(block_info, None, transaction, platform_version)?;
            let term = self.first_validator_term(FIRST_TERM, quorum);
            self.drive.store_validator_terms(
                &ValidatorTerms::V0(vec![term]),
                Some(transaction),
                platform_version,
            )?;
            return self.store_schedule(schedule, transaction, platform_version);
        };

        let [_, this, _, last] = &schedule.rules;
        if this.protocol_version != protocol_version {
            return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                "a block runs at another version than was settled for it",
            )));
        }
        // Only one change of the validators or of the way to decide is on its way at a time.
        let is_settled = this.term == last.term && this.ordered_from == last.ordered_from;
        // The one that this block adds has the parameters of its version.
        let is_even = this.params_version == protocol_version
            && schedule.rules[1..].iter().all(|rules| rules == this);
        let mut next = BlockRulesV0 {
            protocol_version: self.settle_protocol_version(
                block_info,
                &schedule,
                block_platform_state,
                transaction,
                platform_version,
            )?,
            params_version: protocol_version,
            ..last.clone()
        };
        let mut starts_ahead = false;
        if is_settled && this.ordered_from > 0 && !is_ahead {
            next.ordered_from = 0;
        } else if is_even && this.ordered_from == 0 && is_ahead {
            starts_ahead = true;
        } else if is_settled {
            let terms = self.next_validator_term(
                this.term,
                schedule.term_since_ms,
                block_info,
                proposer_pro_tx_hash,
                last_committed_platform_state,
                block_platform_state,
                transaction,
                platform_version,
            )?;
            if let Some((terms, number)) = terms {
                self.drive
                    .store_validator_terms(&terms, Some(transaction), platform_version)?;
                next.term = number;
                schedule.term_since_ms = block_info.time_ms;
            }
        }
        schedule.push_rules(next);
        if starts_ahead {
            // Nobody has ordered the next blocks yet, so it can start with the first of them.
            for rules in &mut schedule.rules[1..] {
                rules.ordered_from = ordered_from(is_ahead, block_info);
            }
        }
        let last_time_ms = schedule.block_times_ms.last().copied();
        self.mark_block(block_info, last_time_ms, transaction, platform_version)?;
        schedule.push_block_time(block_info.time_ms);
        self.store_schedule(schedule, transaction, platform_version)
    }

    /// Marks the first block of a stretch of time, and forgets the marks that are too old.
    fn mark_block(
        &self,
        block_info: &BlockInfo,
        last_time_ms: Option<u64>,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let constants = &platform_version
            .drive_abci
            .validation_and_processing
            .event_constants;
        let stretch = |time_ms: u64| time_ms.checked_div(constants.block_mark_interval_ms);
        let time_ms = block_info.time_ms;
        if last_time_ms.is_some_and(|last| stretch(last) == stretch(time_ms)) {
            return Ok(());
        }
        let marks = self
            .drive
            .fetch_block_marks(Some(transaction), platform_version)?;
        let BlockMarks::V0(mut marks) = marks.unwrap_or(BlockMarks::V0(Vec::new()));
        let oldest_ms = time_ms.saturating_sub(constants.block_mark_retention_ms);
        marks.retain(|mark| mark.time_ms >= oldest_ms);
        marks.push(BlockMarkV0 {
            time_ms,
            height: block_info.height,
        });
        self.drive
            .store_block_marks(&BlockMarks::V0(marks), Some(transaction), platform_version)
            .map_err(Error::Drive)
    }

    fn store_schedule(
        &self,
        schedule: BlockScheduleV0,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        self.drive
            .store_block_schedule(
                &BlockSchedule::V0(schedule),
                Some(transaction),
                platform_version,
            )
            .map_err(Error::Drive)
    }

    /// The protocol version of the block three heights above. It changes with the first block of
    /// an epoch, to the version that the epoch before it settled. When one of the two blocks in
    /// between starts an epoch as well, nobody can tell yet what that settles, and the version
    /// stays until the epoch after it.
    fn settle_protocol_version(
        &self,
        block_info: &BlockInfo,
        schedule: &BlockScheduleV0,
        block_platform_state: &PlatformState,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<u32, Error> {
        let last = &schedule.rules[BLOCK_SCHEDULE_LAG];
        let genesis_time_ms = self.get_genesis_time(
            block_info.height,
            block_info.time_ms,
            transaction,
            platform_version,
        )?;
        let epoch = block_info.epoch.index;
        if self.epoch_index_of(genesis_time_ms, block_info.time_ms)? <= epoch {
            return Ok(last.protocol_version);
        }
        // The times of the two blocks below settle the epochs of the two blocks above.
        for time_ms in schedule.block_times_ms.iter().rev().take(2) {
            if self.epoch_index_of(genesis_time_ms, *time_ms)? > epoch {
                return Ok(last.protocol_version);
            }
        }
        Ok(block_platform_state.next_epoch_protocol_version())
    }
}

/// The first height of the stretch of blocks that starts after this block, or 0 when validators go
/// on running each block before they vote for it.
fn ordered_from(is_ahead: bool, block_info: &BlockInfo) -> u64 {
    match is_ahead {
        true => block_info.height.saturating_add(1),
        false => 0,
    }
}
