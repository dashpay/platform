use crate::version::fee::document_validation::FeeDocumentValidationVersion;

/// Introduced with protocol version 16, the first version that charges a document write for
/// matching its texts; every fee schedule references it, and none before 16 reads it.
///
/// Set from measurements of the `regex` crate at the version the workspace locks (1.13.1),
/// as the processor time of one Apple M-series core, over about 3,500 patterns a contract
/// may register, each against texts of 5,120 bytes of several kinds, taking the slowest text
/// for each. Most match far faster than they are charged for. At these prices a credit
/// bought at most 0.95 nanoseconds of matching in that set. A repeated character and a
/// repeated class took about as long as each other there, which is why a step and a class
/// cost the same.
///
/// A name of 63 bytes against `^[a-zA-Z0-9][a-zA-Z0-9-]{0,61}[a-zA-Z0-9]$` (63 steps and 63
/// classes, 1,108 credits a byte) is charged 70,912 credits, against the 6,750 credits of
/// archive fee for each byte of its transition.
pub const FEE_DOCUMENT_VALIDATION_VERSION1: FeeDocumentValidationVersion =
    FeeDocumentValidationVersion {
        pattern_match_credits_per_text_byte: 100,
        pattern_match_credits_per_step_byte: 8,
        pattern_match_credits_per_class_byte: 8,
    };
