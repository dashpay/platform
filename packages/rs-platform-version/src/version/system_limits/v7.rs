use crate::version::system_limits::v6::SYSTEM_LIMITS_V6;
use crate::version::system_limits::SystemLimits;

/// System limits for protocol version 17. Relative to `SYSTEM_LIMITS_V6`, which protocol
/// version 16 runs on:
///
/// * Random draws: the documents a block creates ask the next block for at most 128 units of
///   draw work (`max_random_draw_work_per_block`, `None` before), one for each value drawn and,
///   for each index entry it moves, one for the entry and one for each property of the index.
///   One document takes at most 32 of them (`max_random_draw_work_per_document`, `None`
///   before). A unit was measured to take up to 212 microseconds on a fast processor (Zen 5),
///   so a block's draws stay under 100 ms on one three times slower.
pub const SYSTEM_LIMITS_V7: SystemLimits = SystemLimits {
    max_random_draw_work_per_block: Some(128), // changed: a block asks for at most 128 units of draw work
    max_random_draw_work_per_document: Some(32), // changed: a document of a drawing type takes at most 32 units of draw work
    ..SYSTEM_LIMITS_V6
};
