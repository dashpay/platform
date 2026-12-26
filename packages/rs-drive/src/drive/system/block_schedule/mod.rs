//! What the last blocks settle for the next ones. Blocks are ordered before the two blocks below
//! them have run, so what holds for a block follows from the third one below it, and stands here
//! until then.

mod fetch_block_marks;
mod fetch_block_schedule;
mod fetch_validator_terms;
mod store_block_marks;
mod store_block_schedule;
mod store_validator_terms;

use crate::error::drive::DriveError;
use crate::error::Error;
use bincode::{Decode, Encode};
use dpp::version::ProtocolVersion;

/// The `Misc` key of the block schedule
pub const BLOCK_SCHEDULE_KEY: &[u8; 1] = b"B";

/// The `Misc` key of the validators of the last block and of the next ones
pub const VALIDATOR_TERMS_KEY: &[u8; 1] = b"V";

/// The `Misc` key of the marks of blocks by time
pub const BLOCK_MARKS_KEY: &[u8; 1] = b"M";

/// How many heights lie between a block and the last one that can settle anything for it
pub const BLOCK_SCHEDULE_LAG: usize = 3;

/// What the last blocks settle for the next ones
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub enum BlockSchedule {
    /// Version 0
    V0(BlockScheduleV0),
}

/// What the last blocks settle for the next ones, version 0
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub struct BlockScheduleV0 {
    /// The times of the last blocks in ms, the newest last: no more than `BLOCK_SCHEDULE_LAG`,
    /// and fewer until so many blocks have recorded theirs
    pub block_times_ms: Vec<u64>,
    /// What holds for the last block, and for the `BLOCK_SCHEDULE_LAG` blocks after it
    pub rules: [BlockRulesV0; BLOCK_SCHEDULE_LAG + 1],
    /// The time of the block that settled the last term
    pub term_since_ms: u64,
}

/// What holds for one block
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub struct BlockRulesV0 {
    /// The protocol version it runs at
    pub protocol_version: ProtocolVersion,
    /// The protocol version whose consensus parameters hold, or 0 for a block whose parameters
    /// were not settled here
    pub params_version: ProtocolVersion,
    /// The number of its validators' term, or 0 for a block whose validators were not settled here
    pub term: u64,
    /// The first height of the stretch of blocks that are ordered ahead, or 0 for a block that
    /// validators run before they vote for it
    pub ordered_from: u64,
}

/// The validators of the last block and of the next ones
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub enum ValidatorTerms {
    /// Version 0, the oldest term first
    V0(Vec<ValidatorTermV0>),
}

/// The validators of a quorum's term. Nothing of it changes before the next term.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct ValidatorTermV0 {
    /// Its number. Terms are counted from 1.
    pub number: u64,
    /// The quorum
    pub quorum_hash: [u8; 32],
    /// The key that its signatures are checked with
    pub threshold_public_key: Vec<u8>,
    /// Its members, in the order of their proTxHashes
    pub members: Vec<TermMemberV0>,
}

/// A member of a quorum in a term
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct TermMemberV0 {
    /// Its proTxHash
    pub pro_tx_hash: [u8; 32],
    /// Whether it proposes. Every member votes.
    pub proposes: bool,
}

/// The first block of each stretch of time, for what counts by time and is kept by height
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub enum BlockMarks {
    /// Version 0, the oldest one first
    V0(Vec<BlockMarkV0>),
}

/// The first block of a stretch of time
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct BlockMarkV0 {
    /// Its time in ms
    pub time_ms: u64,
    /// Its height
    pub height: u64,
}

impl BlockMarks {
    /// The height of the oldest of these blocks.
    pub fn first_height(&self) -> Option<u64> {
        let Self::V0(marks) = self;
        marks.first().map(|mark| mark.height)
    }

    /// Whether one of these blocks is later than `height` and not later than `next`
    pub fn is_any_after_and_until(&self, height: u64, next: u64) -> bool {
        let Self::V0(marks) = self;
        let later = marks.partition_point(|mark| mark.height <= height);
        marks.get(later).is_some_and(|mark| mark.height <= next)
    }
}

impl BlockScheduleV0 {
    /// The time of the block `BLOCK_SCHEDULE_LAG` heights below the next one, when it recorded it
    pub fn settling_block_time_ms(&self) -> Option<u64> {
        let first = self.block_times_ms.len().checked_sub(BLOCK_SCHEDULE_LAG)?;
        self.block_times_ms.get(first).copied()
    }

    /// Adds the time of a new block
    pub fn push_block_time(&mut self, block_time_ms: u64) {
        self.block_times_ms.push(block_time_ms);
        let extra = self.block_times_ms.len().saturating_sub(BLOCK_SCHEDULE_LAG);
        self.block_times_ms.drain(..extra);
    }

    /// Adds what holds for the block `BLOCK_SCHEDULE_LAG` heights above a new one
    pub fn push_rules(&mut self, rules: BlockRulesV0) {
        self.rules.rotate_left(1);
        self.rules[BLOCK_SCHEDULE_LAG] = rules;
    }
}

impl ValidatorTermV0 {
    /// The proTxHashes of the members that propose, in the order in which they do
    pub fn proposers(&self) -> impl Iterator<Item = &[u8; 32]> {
        let members = self.members.iter().filter(|member| member.proposes);
        members.map(|member| &member.pro_tx_hash)
    }
}

impl ValidatorTerms {
    /// The term with this number
    pub fn term(&self, number: u64) -> Option<&ValidatorTermV0> {
        let Self::V0(terms) = self;
        terms.iter().find(|term| term.number == number)
    }

    /// The last term of this quorum
    pub fn term_of_quorum(&self, quorum_hash: &[u8; 32]) -> Option<&ValidatorTermV0> {
        let Self::V0(terms) = self;
        let mut terms = terms.iter().rev();
        terms.find(|term| &term.quorum_hash == quorum_hash)
    }
}

fn to_bytes(item: &impl Encode) -> Result<Vec<u8>, Error> {
    bincode::encode_to_vec(item, bincode::config::standard()).map_err(|_| {
        Error::Drive(DriveError::CorruptedCodeExecution(
            "what is settled for the next blocks must encode",
        ))
    })
}

fn from_bytes<T: Decode<()>>(bytes: &[u8]) -> Result<T, Error> {
    let corrupted = || {
        Error::Drive(DriveError::CorruptedSerialization(
            "what is settled for the next blocks does not decode".to_string(),
        ))
    };
    let (item, read) =
        bincode::decode_from_slice(bytes, bincode::config::standard()).map_err(|_| corrupted())?;
    if read != bytes.len() {
        return Err(corrupted());
    }
    Ok(item)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::version::PlatformVersion;

    #[test]
    fn should_keep_the_times_of_the_last_three_blocks() {
        let mut schedule = BlockScheduleV0::default();
        for time in 1..=2 {
            schedule.push_block_time(time);
            assert_eq!(schedule.settling_block_time_ms(), None);
        }
        for time in 3..=6 {
            schedule.push_block_time(time);
            assert_eq!(schedule.settling_block_time_ms(), Some(time - 2));
            assert_eq!(schedule.block_times_ms.len(), 3);
        }
    }

    #[test]
    fn should_move_the_rules_of_the_next_blocks_up() {
        let rules = |term| BlockRulesV0 {
            term,
            ..Default::default()
        };
        let mut schedule = BlockScheduleV0::default();
        for term in 1..=5 {
            schedule.push_rules(rules(term));
        }
        assert_eq!(schedule.rules, [2, 3, 4, 5].map(rules));
    }

    #[test]
    fn should_read_back_the_stored_terms() {
        let platform_version = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        let transaction = drive.grove.start_transaction();
        let fetch = || {
            drive
                .fetch_validator_terms(Some(&transaction), platform_version)
                .expect("expected to read the terms")
        };
        assert_eq!(fetch(), None);
        let term = |number| ValidatorTermV0 {
            number,
            quorum_hash: [7; 32],
            threshold_public_key: vec![number as u8; 48],
            members: vec![
                TermMemberV0 {
                    pro_tx_hash: [1; 32],
                    proposes: false,
                },
                TermMemberV0 {
                    pro_tx_hash: [2; 32],
                    proposes: true,
                },
            ],
        };
        let terms = ValidatorTerms::V0(vec![term(1), term(2)]);
        drive
            .store_validator_terms(&terms, Some(&transaction), platform_version)
            .expect("expected to write the terms");
        let read = fetch().expect("expected the terms");
        assert_eq!(read, terms);
        assert_eq!(read.term(1), Some(&term(1)));
        assert_eq!(read.term(3), None);
        assert_eq!(read.term_of_quorum(&[7; 32]), Some(&term(2)));
        assert_eq!(term(1).proposers().collect::<Vec<_>>(), [&[2; 32]]);
    }

    #[test]
    fn should_read_back_the_stored_schedule() {
        let platform_version = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        let transaction = drive.grove.start_transaction();
        let fetch = || {
            drive
                .fetch_block_schedule(Some(&transaction), platform_version)
                .expect("expected to read the schedule")
        };
        assert_eq!(fetch(), None);
        for time in [5, u64::MAX] {
            let schedule = BlockSchedule::V0(BlockScheduleV0 {
                block_times_ms: vec![time],
                ..Default::default()
            });
            drive
                .store_block_schedule(&schedule, Some(&transaction), platform_version)
                .expect("expected to write the schedule");
            assert_eq!(fetch(), Some(schedule));
        }
    }

    #[test]
    fn should_neither_read_nor_write_before_protocol_version_18() {
        let platform_version = PlatformVersion::get(17).expect("expected protocol version 17");
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        let schedule = BlockSchedule::V0(BlockScheduleV0::default());
        assert!(matches!(
            drive.fetch_block_schedule(None, platform_version),
            Err(Error::Drive(DriveError::VersionNotActive { .. }))
        ));
        assert!(matches!(
            drive.store_block_schedule(&schedule, None, platform_version),
            Err(Error::Drive(DriveError::VersionNotActive { .. }))
        ));
        assert!(matches!(
            drive.fetch_validator_terms(None, platform_version),
            Err(Error::Drive(DriveError::VersionNotActive { .. }))
        ));
        assert!(matches!(
            drive.store_validator_terms(&ValidatorTerms::V0(vec![]), None, platform_version),
            Err(Error::Drive(DriveError::VersionNotActive { .. }))
        ));
    }
}
