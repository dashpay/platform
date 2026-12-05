//! An index of a document type.

use super::keywords::keywords;
use super::shapes::{codes, names, shapes};
use super::support::{OneOrMany, Single};

/// The most properties an index lists. The document meta-schema of every protocol version
/// holds an index's `properties` to it, and the check of a typed definition after it, so no
/// registered document type has an index of more. The index structure of a document type is
/// as deep as its longest index and is built, compared and dropped by recursion, so a reader
/// of definitions nothing has authenticated holds an index to it before building one.
pub(in crate::data_contract) const MAX_INDEX_PROPERTIES: usize = 10;

codes! {
    /// `resolution` of a contested index, as
    /// [`ContestedIndexResolution`](crate::data_contract::document_type::ContestedIndexResolution)
    /// numbers it.
    pub enum ContestResolution {
        /// A masternode vote among the identities contending.
        0 => MasternodeVote,
        /// The same, without the choice to lock the value.
        1 => MasternodeVoteNoLocking,
        /// A masternode vote among the documents entered, each a contender of its own.
        2 => MasternodeVoteOnDocuments,
    }
}

keywords! {
    /// The keywords of an index.
    pub struct Index {
        always {
            /// The index's name, unique in its document type.
            "name" => name: String,
        }
        /// The properties the index keys documents by, in order.
        "properties" => properties: Vec<Single<SortOrder>>,
        /// Whether no two documents may hold the same values for all of the index's properties.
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
        /// The index whose entries this index counts: one counter for each group of its own
        /// properties, in place of an entry for each document.
        "summableOffCountIndex" => summable_off_count_index: String,
    }
}

names! {
    /// The order an index keeps a property in. An index keeps every property ascending: a query
    /// reads it in either direction.
    pub enum SortOrder {
        /// Ascending.
        "asc" => Asc,
    }
}

keywords! {
    /// `contested`: how a contested key is decided.
    pub struct Contested {
        always {
            /// How a contest is resolved.
            "resolution" => resolution: ContestResolution,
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

shapes! {
    /// `countable`.
    "a boolean or a way of counting"
    pub enum Countable {
        /// Written as `true` or `false`.
        bool => Flag(bool),
        /// Written by name.
        str => Mode(CountableMode),
    }
}

names! {
    /// How an index counts.
    pub enum CountableMode {
        /// It does not.
        "notCountable" => NotCountable,
        /// It keeps a count.
        "countable" => Countable,
        /// It keeps a count at every node, so a count can start at an offset.
        "countableAllowingOffset" => CountableAllowingOffset,
    }
}

shapes! {
    /// A ranking keyword.
    "a boolean or an object naming levels"
    pub enum Ranked {
        /// Written as `true` or `false`: at the index's last level.
        bool => Flag(bool),
        /// At the levels named.
        map => At(RankedAt),
    }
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
            /// The length of each window, in seconds: a multiple of `step`.
            "range" => range: u64,
            /// The seconds between the starts of two windows.
            "step" => step: u64,
        }
        /// The shift of the window starts, in seconds: they fall at `phase` and every `step`
        /// after it.
        "phase" => phase: u64,
        /// For how many seconds after its window's start an entry is kept.
        "ttl" => ttl: u64,
    }
}

keywords! {
    /// `integerRange`: an integer keyed by its bucket.
    pub struct IntegerRange {
        always {
            /// The property holding the integer.
            "on" => on: String,
            /// The length of each window, in the property's units: a multiple of `step`.
            "range" => range: u64,
            /// The distance between the starts of two windows.
            "step" => step: u64,
        }
        /// The shift of the window starts, which fall at `phase` and every `step` either way
        /// from it.
        "phase" => phase: u64,
    }
}

shapes! {
    /// `skipIfAbsent`.
    "a boolean or a list of properties"
    pub enum SkipIfAbsent {
        /// Written as `true` or `false`: every optional property of the index, a system
        /// property and a value read through a reference aside.
        bool => Flag(bool),
        /// The properties named.
        seq => Properties(Vec<String>),
    }
}

impl Index {
    /// How many properties the index lists.
    pub(in crate::data_contract) fn properties_count(&self) -> usize {
        self.properties.as_ref().map_or(0, Vec::len)
    }

    /// Whether the index lists more properties than an index may ([`MAX_INDEX_PROPERTIES`]).
    /// The one reading of that limit for the readers that hold an index to it before a
    /// document type is built: a mempool and a reader of bytes nothing has authenticated.
    pub(in crate::data_contract) fn lists_too_many_properties(&self) -> bool {
        self.properties_count() > MAX_INDEX_PROPERTIES
    }
}
