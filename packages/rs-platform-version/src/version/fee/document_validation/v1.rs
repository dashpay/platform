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
///
/// A list element a rule looks through costs what one a `where` entry reads costs
/// (`where_list_credits_per_element` of the `document_reference` group). Measured the same
/// way, 16 rules of ten `contains` each over 1,024 elements took 1.1 to 2.9 nanoseconds an
/// element for identifiers and strings, and 29 for the slowest form an element may be held
/// in, an identifier written as a list of 32 integers that differs from the one looked for
/// in its last byte. A rule looking for a member among 100 is charged 10,000 credits.
pub const FEE_DOCUMENT_VALIDATION_VERSION1: FeeDocumentValidationVersion =
    FeeDocumentValidationVersion {
        pattern_match_credits_per_text_byte: 100,
        pattern_match_credits_per_step_byte: 8,
        pattern_match_credits_per_class_byte: 8,
        rule_list_credits_per_element: 100,
    };
