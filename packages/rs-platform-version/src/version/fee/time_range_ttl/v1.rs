use crate::version::fee::time_range_ttl::FeeTimeRangeTtlVersion;

/// Introduced with protocol version 16, the first version that removes the expired windows
/// of a `timeRange` index with a `ttl` after a block's state transitions; every fee schedule
/// references it, and none before 16 reads it.
///
/// Sized for a window of a million groups whose values take 32 bytes, the size of an
/// identifier. Measured on protocol version 16 (drive
/// `drain_expired_time_range_buckets_within_budget`, priced by `FEE_VERSION5`) for an index
/// of `$createdAt` and one more property, in credits of processing for the two trees a group
/// has, its value tree and its reference tree:
///
/// | groups in the window | plain | `rangeAverageable` | `rankedAverageable` |
/// |---|---|---|---|
/// | 40 | 1,406,000 | 1,625,000 | 2,929,000 |
/// | 400 | 1,809,000 | 2,187,000 | 4,628,000 |
/// | 10,000 | 2,340,000 | 2,929,000 | 6,700,000 |
/// | 100,000 | 2,851,000 | 3,642,000 | 8,677,000 |
/// | 1,000,000 | 3,221,000 | 4,160,000 | 10,121,000 to 10,279,000 |
/// | prepaid | 4,350,000 | 4,350,000 | 10,750,000 |
///
/// A removal takes the tree's element out of its parent and rehashes every tree above it,
/// so it costs more the deeper the index, the more entries the parent holds and the longer
/// their values. Under a ranked property each of the two removals also rewrites the group's
/// row in the ranking, which grows the same way: 6,400,000 of the prepaid for the ranked
/// index above. An index that ranks by more than one aggregate, or ranks a property that is
/// not its last, rewrites more rows and prepays each. Of the other kinds, the count and sum
/// ones cost less than the average one of the same group.
///
/// The same window costs a percent or two more or less by the order it was filled in, so the
/// prices keep a few percent above the dearest measure.
///
/// The million groups are checked by the ignored drive tests
/// `should_prepay_the_removals_of_a_window_of_a_million_groups_of_*`.
pub const FEE_TIME_RANGE_TTL_VERSION1: FeeTimeRangeTtlVersion = FeeTimeRangeTtlVersion {
    cleanup_processing_cost_per_tree: 1_800_000,
    cleanup_processing_cost_per_tree_path_level: 50_000,
    cleanup_processing_cost_per_ranking: 3_200_000,
};
