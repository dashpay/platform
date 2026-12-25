//! What the last blocks settle for the next ones. Blocks are ordered before the two blocks below
//! them have run, so what holds for a block follows from the third one below it, and stands here
//! until then.

mod fetch_block_schedule;
mod store_block_schedule;

use crate::error::drive::DriveError;
use crate::error::Error;
use bincode::{Decode, Encode};

/// The `Misc` key of the block schedule
pub const BLOCK_SCHEDULE_KEY: &[u8; 1] = b"B";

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
}

impl BlockSchedule {
    fn to_bytes(&self) -> Result<Vec<u8>, Error> {
        bincode::encode_to_vec(self, bincode::config::standard()).map_err(|_| {
            Error::Drive(DriveError::CorruptedCodeExecution(
                "the block schedule must encode",
            ))
        })
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, Error> {
        let corrupted = || {
            Error::Drive(DriveError::CorruptedSerialization(
                "the stored block schedule does not decode".to_string(),
            ))
        };
        let (schedule, read) = bincode::decode_from_slice(bytes, bincode::config::standard())
            .map_err(|_| corrupted())?;
        if read != bytes.len() {
            return Err(corrupted());
        }
        Ok(schedule)
    }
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
    }
}
