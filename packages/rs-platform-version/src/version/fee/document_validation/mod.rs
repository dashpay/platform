use bincode::{Decode, Encode};

pub mod v1;

/// Fees of checking a document against its document type, read from protocol version 16:
/// matching its texts against patterns, and looking through its lists for the rules of its
/// type (`rule_list_credits_per_element`).
///
/// A text of a document is matched against the `pattern` its type declares for it, and
/// against the `regexPattern` of each contested index that names its property. Matching
/// takes time in proportion to the length of the text and to the size of the pattern, so a
/// document write is charged for both, as processing, before any text is matched: for
/// every text that reaches a pattern, its bytes plus one times the price of one byte
/// against that pattern. The price of a byte is `pattern_match_credits_per_text_byte`, plus
/// `pattern_match_credits_per_step_byte` for each step of the pattern and
/// `pattern_match_credits_per_class_byte` for each class, counted from the pattern's syntax
/// (`PatternSize` in dpp), so every node charges the same.
///
/// The count is the most the match can take, whichever way the `regex` crate runs it: a
/// part under a counted repetition counts once for each time it may occur. Most patterns
/// match far faster than that, and are charged for it all the same, since which patterns do
/// cannot be told from their syntax. A pattern that bounds a length with a repetition
/// (`^.{1,2000}$`) is charged for 2,000 classes on every byte, and one that leaves the
/// length to `maxLength` (`^.+$`) for one.
///
/// It is a price, not a bound: `SystemLimits::max_state_transition_pattern_match_fee`
/// bounds what the documents of one transition may be charged together, and so the work.
///
/// Compiling a pattern is not charged here. A pattern is compiled once for each time its
/// contract is loaded, the first time a text reaches it, and registration holds what a
/// contract's patterns compile to (`max_schema_pattern_compiled_size`).
///
/// Every earlier schedule carries the same group; it is unread there, where nothing is
/// charged for matching.
#[derive(Clone, Debug, Encode, Decode, Default, PartialEq, Eq)]
pub struct FeeDocumentValidationVersion {
    /// Credits per byte of a text matched against a pattern, whatever the pattern holds.
    pub pattern_match_credits_per_text_byte: u64,
    /// Credits per byte of the text for each step of the pattern: a character, a group, a
    /// repetition, an anchor.
    pub pattern_match_credits_per_step_byte: u64,
    /// Credits per byte of the text for each class of the pattern: whatever admits more
    /// than one character, a word boundary, and each Unicode property a class names.
    pub pattern_match_credits_per_class_byte: u64,
    /// Credits per list element a `contains` condition may look through when a rule of the
    /// document type judges a write: a rule of `propertyConstraints` or `deleteConstraints`,
    /// the `when` of an `immutable` entry or of a permission rule, or a `retractedWhen`. A
    /// `contains` looks for one value among the elements of an array, so judging it takes
    /// time in proportion to the array's length, and a rule may hold several. Every
    /// `contains` of a rule that judges the write is charged for every element of the array
    /// it names, as processing, before the rule is judged, whether or not the judging
    /// reaches it (`PropertyConstraint::list_elements_read` in dpp). The array is the
    /// document's own, the stored version's, or that of a document a reference points at.
    ///
    /// It is a price, not a bound: the work is bounded by what a document type may declare
    /// (`max_property_constraints` rules of `max_property_constraint_nodes` nodes) and by
    /// what an array may hold (`max_typed_array_items`).
    pub rule_list_credits_per_element: u64,
}
