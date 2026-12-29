use crate::version::system_limits::v7::SYSTEM_LIMITS_V7;
use crate::version::system_limits::SystemLimits;

/// System limits for protocol version 18, whose blocks come about every 0.3 seconds. Relative to
/// `SYSTEM_LIMITS_V7`:
///
/// * The end of a block drops at most 256 trees and entries of expired time range windows instead of
///   1,024, which takes some 50 ms with what follows the commit. Once the oldest window is more than
///   ten minutes late a block drops up to 512 (`max_time_range_ttl_drops_per_late_block`,
///   `late_time_range_ttl_window_ms`, both `None` before). For entries of the queue from before it
///   loads four contracts at most (`max_time_range_ttl_contract_loads_per_block`, `None` before).
/// * A state transition creates at most 5,316 trees and entries that expire
///   (`max_expiring_trees_per_transition`, `None` before). That is as many as one document can: nine
///   indexes over 24 windows with nine properties below, and a tenth over 20 windows whose first
///   property is a list of two. A value drawn at random counts twice the work of its draw besides;
///   the limit on that work leaves an index with one so few windows that no such type comes near.
///   One that creates more than 900 runs only at every 32nd height
///   (`max_expiring_trees_in_each_long_turn`, `None` before).
/// * The end of a block deletes expired documents up to a weight of 320 instead of 1,024
///   (`max_document_expiration_weight_per_block`). What a document weighs counts when it is written
///   (`OrderCosts::expiring_weight`), so no more can come.
/// * One document of a type with a `ttl` weighs at most 512, if the type is new
///   (`max_document_expiration_weight_per_document`, `None` before). That is seven indexes of three
///   properties over 24 windows each.
pub const SYSTEM_LIMITS_V8: SystemLimits = SystemLimits {
    max_time_range_ttl_drops_per_block: Some(256), // changed: fewer in each of more blocks
    max_time_range_ttl_drops_per_late_block: Some(512), // changed: more when the oldest window is late
    late_time_range_ttl_window_ms: Some(10 * 60 * 1_000), // changed: a window is late after ten minutes
    max_time_range_ttl_contract_loads_per_block: Some(4), // changed: the entries of others wait
    max_expiring_trees_per_transition: Some(5_316), // changed: no batch creates more of these than one document can
    max_expiring_trees_in_each_long_turn: Some(900), // changed: what creates more has fewer turns
    max_document_expiration_weight_per_block: 320,  // changed: fewer in each of more blocks
    max_document_expiration_weight_per_document: Some(512), // changed: one deletion takes a part of a block
    ..SYSTEM_LIMITS_V7
};
