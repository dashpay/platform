//! Finalized epoch related types and helpers
use dpp::block::epoch::{EpochIndex, MAX_EPOCH};

/// Query used to fetch multiple finalized epochs from Platform.
#[derive(Clone, Debug)]
pub struct FinalizedEpochQuery {
    /// Starting epoch index.
    pub start_epoch_index: EpochIndex,
    /// Whether to include the start epoch.
    pub start_epoch_index_included: bool,
    /// Ending epoch index.
    pub end_epoch_index: EpochIndex,
    /// Whether to include the end epoch.
    pub end_epoch_index_included: bool,
}

impl FinalizedEpochQuery {
    /// The range of `count` consecutive epochs from `start`, itself included: those above it when
    /// `ascending`, else those below it. A range that would run past the first or the
    /// last epoch ends there.
    ///
    /// The bounds are always lower first, which every protocol version proves alike, so a
    /// caller that wants the newest epoch first orders the answer itself.
    pub fn page(start: EpochIndex, count: u32, ascending: bool) -> Self {
        let span = EpochIndex::try_from(count.saturating_sub(1)).unwrap_or(EpochIndex::MAX);
        if ascending {
            // A start above the last epoch stays as given: the node refuses it.
            let end = start.saturating_add(span).min(MAX_EPOCH.max(start));
            Self::from((start, end))
        } else {
            Self::from((start.saturating_sub(span), start))
        }
    }
}

impl Default for FinalizedEpochQuery {
    fn default() -> Self {
        Self {
            start_epoch_index: 0,
            start_epoch_index_included: true,
            end_epoch_index: 0,
            end_epoch_index_included: true,
        }
    }
}

impl From<(EpochIndex, EpochIndex)> for FinalizedEpochQuery {
    fn from((start, end): (EpochIndex, EpochIndex)) -> Self {
        Self {
            start_epoch_index: start,
            start_epoch_index_included: true,
            end_epoch_index: end,
            end_epoch_index_included: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(start: EpochIndex, count: u32, ascending: bool) -> (EpochIndex, EpochIndex) {
        let query = FinalizedEpochQuery::page(start, count, ascending);
        assert!(query.start_epoch_index_included && query.end_epoch_index_included);
        (query.start_epoch_index, query.end_epoch_index)
    }

    #[test]
    fn should_cover_count_epochs_from_the_start_in_either_direction() {
        assert_eq!(page(5, 1, true), (5, 5));
        assert_eq!(page(5, 1, false), (5, 5));
        assert_eq!(page(5, 3, true), (5, 7));
        assert_eq!(page(5, 3, false), (3, 5));
    }

    #[test]
    fn should_end_at_the_first_and_the_last_epoch() {
        assert_eq!(page(1, 100, false), (0, 1));
        assert_eq!(page(MAX_EPOCH - 1, 100, true), (MAX_EPOCH - 1, MAX_EPOCH));
        assert_eq!(page(0, u32::MAX, true), (0, MAX_EPOCH));
    }
}
