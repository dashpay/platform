use crate::version::fee::time_range_ttl::FeeTimeRangeTtlVersion;

/// Introduced with protocol version 16, the first version that removes the expired windows
/// of a `timeRange` index with a `ttl` after a block's state transitions; every fee schedule
/// references it, and none before 16 reads it.
///
/// Measured on protocol version 16 (drive `drain_expired_time_range_buckets_within_budget`
/// over 24 windows, priced by `FEE_VERSION5`), in credits of processing per removal, the
/// queue entries left out:
///
/// | index | groups per window | measured | prepaid |
/// |---|---|---|---|
/// | two properties | 40 | 716,000 | 880,000 |
/// | two properties | 400 | 827,000 | 875,000 |
/// | two properties | 2,000 | 917,000 | 875,000 |
/// | two properties, `rangeAverageable` | 40 | 819,000 | 880,000 |
/// | three properties | 40 | 756,000 | 927,000 |
/// | ten properties | 40 | 1,081,000 | 1,274,000 |
/// | two properties, ranked | 40 | 1,178,000 to 1,255,000 | 1,465,000 |
/// | two properties, ranked | 400 | 1,526,000 to 1,640,000 | 1,474,000 |
/// | two properties, ranked | 2,000 | 1,759,000 | 1,475,000 |
/// | three properties, ranked | 40 | 843,000 to 861,000 | 1,223,000 |
///
/// A removal takes the tree's element out of its parent and rehashes every tree above it,
/// so it costs more the deeper the index and the more entries the parent holds. Under a
/// ranked index a group's removal also rewrites the ordering of its tree, which costs more
/// the more groups the tree ranks: little under the three property index above, where each
/// ranked tree holds one group, and most under the two property one, where it holds them
/// all.
pub const FEE_TIME_RANGE_TTL_VERSION1: FeeTimeRangeTtlVersion = FeeTimeRangeTtlVersion {
    cleanup_processing_cost_per_tree: 500_000,
    cleanup_processing_cost_per_tree_path_level: 50_000,
    cleanup_processing_cost_per_ranked_tree: 1_200_000,
};
