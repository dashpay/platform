use crate::version::system_limits::v6::SYSTEM_LIMITS_V6;
use crate::version::system_limits::SystemLimits;

/// System limits for protocol version 17. Relative to `SYSTEM_LIMITS_V6`, which protocol
/// version 16 runs on:
///
/// * Random draws: the documents a block creates ask the next block for at most 192 units of
///   draw work (`max_random_draw_work_per_block`, `None` before), and one document for at most
///   64 (`max_random_draw_work_per_document`, `None` before). The units count the document
///   written again, those read through its references, the index entries added and those
///   refreshed (`DocumentTypeBasicMethods::random_draw_work`), each for at most about a million
///   instructions with 100,000 documents of the type stored and the state in memory.
pub const SYSTEM_LIMITS_V7: SystemLimits = SystemLimits {
    max_random_draw_work_per_block: Some(192), // changed: a block asks for at most 192 units of draw work
    max_random_draw_work_per_document: Some(64), // changed: a document of a drawing type takes at most 64 units of draw work
    ..SYSTEM_LIMITS_V6
};
