//! Block time information for synchronization tracking.

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dpp::prelude::{BlockHeight, CoreBlockHeight, TimestampMillis};

/// Block height, core chain height, and timestamp for tracking sync state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct BlockTime {
    pub height: BlockHeight,
    pub core_height: CoreBlockHeight,
    pub timestamp: TimestampMillis,
}

impl BlockTime {
    pub fn new(
        height: BlockHeight,
        core_height: CoreBlockHeight,
        timestamp: TimestampMillis,
    ) -> Self {
        Self {
            height,
            core_height,
            timestamp,
        }
    }

    pub fn is_older_than(&self, current_timestamp: TimestampMillis, max_age_millis: u64) -> bool {
        (current_timestamp - self.timestamp) > max_age_millis
    }
}

impl From<ResponseMetadata> for BlockTime {
    fn from(metadata: ResponseMetadata) -> Self {
        Self::new(
            metadata.height,
            metadata.core_chain_locked_height,
            metadata.time_ms,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_time_fields_and_age_checks() {
        let metadata = ResponseMetadata {
            height: 1000,
            core_chain_locked_height: 42,
            time_ms: 1_700_000_000_000,
            ..Default::default()
        };
        let bt = BlockTime::from(metadata);
        assert_eq!(bt, BlockTime::new(1000, 42, 1_700_000_000_000));
        assert!(!bt.is_older_than(1_700_000_000_050, 100));

        let bt = BlockTime::new(100000, 900000, 1000);
        assert_eq!(
            (bt.height, bt.core_height, bt.timestamp),
            (100000, 900000, 1000)
        );
        assert!(!bt.is_older_than(1050, 100));
        assert!(bt.is_older_than(1200, 100));
        assert!(!bt.is_older_than(1100, 100));
        assert!(bt.is_older_than(1101, 100));
    }
}
