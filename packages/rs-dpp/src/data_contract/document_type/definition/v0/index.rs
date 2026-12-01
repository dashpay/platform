//! An index of a document type.

use super::keywords::keywords;
use super::support::{OneOrMany, Single};
use bincode::{Decode, DecodeUntrusted, Encode};
use serde::{Deserialize, Serialize};

keywords! {
    /// The keywords of an index.
    pub struct Index {
        always {
            /// The index's name, unique in its document type.
            "name" => name: String,
        }
        /// The properties the index keys documents by, in order.
        "properties" => properties: Vec<Single<SortOrder>>,
        /// Whether two documents may share the key.
        "unique" => unique: bool,
        /// Whether a document with none of the properties set is still indexed.
        "nullSearchable" => null_searchable: bool,
        /// The index is contested: who takes a key may be decided by a vote.
        "contested" => contested: Contested,
        /// Whether the index counts its documents.
        "countable" => countable: Countable,
        /// Whether the index counts its documents over a range of its last property.
        "rangeCountable" => range_countable: bool,
        /// The property the index sums.
        "summable" => summable: String,
        /// Whether the index sums over a range of its last property.
        "rangeSummable" => range_summable: bool,
        /// The property the index averages.
        "averageable" => averageable: String,
        /// Whether the index averages over a range of its last property.
        "rangeAverageable" => range_averageable: bool,
        /// Whether the index ranks its keys by count.
        "rankedCountable" => ranked_countable: Ranked,
        /// Whether the index ranks its keys by sum.
        "rankedSummable" => ranked_summable: Ranked,
        /// Whether the index ranks its keys by average.
        "rankedAverageable" => ranked_averageable: Ranked,
        /// The index keys a time by the bucket it falls in.
        "timeRange" => time_range: TimeRange,
        /// The index keys an integer by the bucket it falls in.
        "integerRange" => integer_range: IntegerRange,
        /// What the index stores at its last level, for a type that stores only its indexes.
        "terminal" => terminal: OneOrMany<String>,
        /// Whether the index's keys are created ahead of the documents that fill them.
        "preallocated" => preallocated: bool,
        /// Whether the index's entries outlive the document's deletion.
        "outlivesDelete" => outlives_delete: bool,
        /// Whether a document missing a property is left out of the index.
        "skipIfAbsent" => skip_if_absent: SkipIfAbsent,
        /// The count index this index adds sums to.
        "summableOffCountIndex" => summable_off_count_index: String,
    }
}

/// The order an index keeps a property in. An index keeps every property ascending: a query
/// reads it in either direction.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted,
)]
#[serde(rename_all = "camelCase")]
pub enum SortOrder {
    /// Ascending.
    Asc,
}

keywords! {
    /// `contested`: how a contested key is decided.
    pub struct Contested {
        always {
            /// How a contest is resolved: 0, a masternode vote among the identities contending;
            /// 1, the same without the choice to lock the value; 2, a masternode vote among the
            /// documents entered, each a contender of its own.
            "resolution" => resolution: u8,
        }
        /// The values a contest applies to: a property and the pattern its value matches.
        "fieldMatches" => field_matches: Vec<FieldMatch>,
        /// What the contest is about.
        "description" => description: String,
    }
}

keywords! {
    /// A property with the pattern its value matches for a contest to apply.
    pub struct FieldMatch {
        always {
            /// The property.
            "field" => field: String,
            /// The pattern.
            "regexPattern" => regex_pattern: String,
        }
    }
}

/// `countable`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[serde(untagged)]
pub enum Countable {
    /// Written as `true` or `false`.
    Flag(bool),
    /// Written by name.
    Mode(CountableMode),
}

/// How an index counts.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted,
)]
#[serde(rename_all = "camelCase")]
pub enum CountableMode {
    /// It does not.
    NotCountable,
    /// It keeps a count.
    Countable,
    /// It keeps a count at every node, so a count can start at an offset.
    CountableAllowingOffset,
}

/// A ranking keyword.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[serde(untagged)]
pub enum Ranked {
    /// Written as `true` or `false`: at the index's last level.
    Flag(bool),
    /// At the levels named.
    At(RankedAt),
}

keywords! {
    /// The levels a ranking keyword names.
    pub struct RankedAt {
        always {
            /// The properties whose levels are ranked.
            "at" => at: OneOrMany<String>,
        }
    }
}

keywords! {
    /// `timeRange`: a time keyed by its bucket.
    pub struct TimeRange {
        always {
            /// The property holding the time.
            "on" => on: String,
            /// How much time the index covers.
            "range" => range: u64,
            /// The width of a bucket.
            "step" => step: u64,
        }
        /// Where the first bucket starts.
        "phase" => phase: u64,
        /// How long an entry is kept.
        "ttl" => ttl: u64,
    }
}

keywords! {
    /// `integerRange`: an integer keyed by its bucket.
    pub struct IntegerRange {
        always {
            /// The property holding the integer.
            "on" => on: String,
            /// How many values the index covers.
            "range" => range: u64,
            /// The width of a bucket.
            "step" => step: u64,
        }
        /// Where the first bucket starts.
        "phase" => phase: u64,
    }
}

/// `skipIfAbsent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[serde(untagged)]
pub enum SkipIfAbsent {
    /// Written as `true` or `false`: any of the index's properties.
    Flag(bool),
    /// The properties named.
    Properties(Vec<String>),
}
