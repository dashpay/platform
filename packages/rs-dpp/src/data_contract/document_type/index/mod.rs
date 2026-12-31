use crate::data_contract::document_type::definition::v0::index::{
    Countable as DefinedCountable, CountableMode as DefinedCountableMode, Index as DefinedIndex,
    Ranked as DefinedRanked, SkipIfAbsent as DefinedSkipIfAbsent, SortOrder as DefinedSortOrder,
};
#[cfg(all(feature = "json-conversion", feature = "serde-conversion"))]
use crate::serialization::JsonConvertible;
#[cfg(all(feature = "value-conversion", feature = "serde-conversion"))]
use crate::serialization::ValueConvertible;
#[cfg(feature = "serde-conversion")]
use serde::{Deserialize, Serialize};

#[derive(Debug, PartialEq, PartialOrd, Clone, Eq)]
#[cfg_attr(feature = "serde-conversion", derive(Serialize, Deserialize))]
pub enum OrderBy {
    #[cfg_attr(feature = "serde-conversion", serde(rename = "asc"))]
    Asc,
    #[cfg_attr(feature = "serde-conversion", serde(rename = "desc"))]
    Desc,
}

use crate::data_contract::document_type::class_methods::consensus_or_protocol_data_contract_error;
use crate::data_contract::errors::DataContractError;

use crate::ProtocolError;
use anyhow::anyhow;

use crate::data_contract::document_type::property_names;
#[cfg(feature = "validation")]
use crate::data_contract::document_type::schema::validation_schema::pattern_size::PatternSize;
use crate::data_contract::document_type::ContestedIndexResolution::MasternodeVote;
#[cfg(feature = "validation")]
use crate::data_contract::errors::DataContractError::RegexError;
use platform_value::{Identifier, Value, ValueMap};
use platform_version::version::PlatformVersion;
use regex::Regex;
use std::cmp::Ordering;
use std::mem;
use std::sync::OnceLock;
use std::{collections::BTreeMap, convert::TryFrom};

mod bucketing;
mod contest_decided_by_values;
mod contest_keyed_by_top_level_properties;
mod derived_index_property;
mod extract_contested_values;
pub mod integer_range;
#[cfg(test)]
mod integer_range_parse_tests;
mod outlives_delete;
pub mod preallocation;
pub mod random_index;
pub mod summable_off_count_index;
pub mod time_range;
mod typed_arrays;

pub use bucketing::IndexBucketing;
pub(crate) use derived_index_property::{
    parse_derived_index_property_name, reads_through_reference, DerivedIndexPropertyName,
};
pub use derived_index_property::{DerivedIndexField, DerivedIndexProperty};
pub use extract_contested_values::contested_index_identifier;
pub use integer_range::{IntegerRangeKeyType, IntegerRangeTransform};
pub use outlives_delete::index_only_row_commits_created_at;
pub use preallocation::{
    referenced_value_kept_on_removal, PreallocatedKeySource, PreallocationBinding,
};
pub use time_range::TimeRangeTransform;

/// Index-level keyword opting the index's terminal property-name tree into the
/// **Count** ranking axis: an ordered secondary tree keyed by each group's
/// document count, so "top / bottom K groups by count" is O(log n + k) with a
/// proof. Requires `rangeCountable: true` on the same index. Only recognized
/// from document meta-schema v3 (protocol version 14); see
/// [`Index::try_from_value_map`].
pub const RANKED_COUNTABLE: &str = "rankedCountable";
/// Index-level keyword opting the index's terminal property-name tree into the
/// **Sum** ranking axis (ordered by each group's sum of the `summable`
/// property). Requires `rangeSummable` on the same index. Meta-schema v3+.
pub const RANKED_SUMMABLE: &str = "rankedSummable";
/// Index-level keyword opting the index's terminal property-name tree into the
/// **Avg** ranking axis (ordered by each group's average of the `averageable`
/// property). Requires `rangeAverageable` semantics — i.e. both range axes.
/// Meta-schema v3+.
///
/// Deliberately *not* sugar for the other two ranked flags: each ranking axis
/// costs its own secondary tree, so `rankedAverageable` adds the Avg axis and
/// nothing else.
pub const RANKED_AVERAGEABLE: &str = "rankedAverageable";
/// Index-level keyword bucketing the index's first property (a millisecond
/// timestamp) into fixed-length, regularly-spaced, possibly overlapping time
/// ranges whose window is declared in seconds; a document is indexed under
/// every range containing its timestamp. See [`TimeRangeTransform`].
/// Meta-schema v3+ (protocol version 14).
pub const TIME_RANGE: &str = "timeRange";
/// Index-level keyword bucketing the index's first property (a required
/// integer property) into fixed-length, regularly-spaced, possibly
/// overlapping value windows; a document is indexed under every window
/// containing its value. The integer counterpart of [`TIME_RANGE`]. See
/// [`IntegerRangeTransform`]. Meta-schema v3+ (protocol version 14).
pub const INTEGER_RANGE: &str = "integerRange";
/// Upper bound (exclusive) on `timeRange.phase`, in seconds: one 365-day
/// year. The phase aligns window boundaries within one step, and combined
/// with `phase < step` this cap is what makes the uncovered region before
/// the grid's first bucket (`[0, phase)` on the millisecond timeline)
/// unreachable: it stays strictly inside 1970–1971, decades before any
/// Platform block time, so a required system timestamp — which consensus
/// validates against block time — can never fall outside every window.
/// Without the cap, a sub-step phase on a huge step could sit years in the
/// future, silently unindexing valid documents and bypassing unique
/// time-range constraints until it passed. A structural rule (like
/// `range % step == 0`), not a versioned limit: it is part of what makes a
/// transform well-formed at all.
pub const MAX_TIME_RANGE_PHASE_SECONDS: u64 = 31_536_000;
/// Index-level keyword naming the property — or the ordered list of
/// properties, for a composite terminal — whose encoded value(s),
/// concatenated, are the index entry's **member key** on an `indexOnly`
/// document type: the docId-analog terminal key stored under the `0` storage
/// marker, where a normal index stores the document id. Each component is
/// `"$ownerId"` (the default) or any schema property a prefix position could
/// carry (identifiers with or without a `refersTo`, bounded byte arrays and
/// strings, integers, booleans, dates), every component but the last fixed
/// width. An index with no `properties` is a flat index keyed by its
/// terminal alone. Only allowed on indexOnly document types; the
/// doc-type-level validation rejects it elsewhere. Meta-schema v3+ (protocol
/// version 14).
pub const TERMINAL: &str = "terminal";
/// Index-level keyword opting the index into **path preallocation**: when a
/// document of the refersTo-referenced type is created, the index's dynamic
/// trees for entries referencing that document — every value tree down to the
/// empty `0` member bucket — are created right then, paid by the referenced
/// document's creator, so the FIRST index entry costs the same as every later
/// one (an item insert into existing trees). Only meaningful when the whole
/// index path is a pure function of the referenced document: every index
/// property must be either the referring property itself (it equals the
/// referenced document's `$id`) or a referring value of that property's
/// `refersTo` `where` (consensus-enforced equal to a referenced-document
/// property, its `$ownerId` and `$creatorId` included). A typed array the
/// `where` makes equal to a referenced typed array holds exactly the
/// referenced document's list, so its level takes one key per element of that
/// list. Only allowed on
/// indexOnly document types with a same-contract `permanentDocument`
/// reference, or a `moderatedDocument` one whose removal record keeps every
/// key of the path; the doc-type-level and whole-contract validation reject
/// every other shape. See [`preallocation`]. Meta-schema v3+ (protocol version 14).
pub const PREALLOCATED: &str = "preallocated";
/// Index-level keyword letting the index's entries **outlive a delete of
/// their document**: a delete removes the document's entries in every other
/// index and leaves this one's to expire with their window, and a create
/// whose entry here already exists (left by a deleted document with the same
/// key) writes over it rather than being refused as a duplicate. The index's
/// key must hold the key of an index a delete clears, so no two documents in
/// state share an entry. A value
/// only such indexes use (`$createdAt`, when only they involve it) is then
/// neither carried by a delete nor part of the row commitment. Only allowed
/// on a `timeRange` index with a `ttl` of an indexOnly document type, so a
/// left entry expires with its window; not with a sum, and not on a type
/// with `entryPayload` (a kept entry keeps its own values). Meta-schema v3+
/// (protocol version 14).
pub const OUTLIVES_DELETE: &str = "outlivesDelete";
/// Index-level keyword opting the index into **conditional participation**:
/// a document that omits any property of the index's *skip set* writes no
/// entry into this index, and a delete (or, on a stored type, a replace)
/// recomputes the same skip from the document's values. The value is `true`
/// (the skip set is every optional property of the index) or an array naming
/// the skip set. A skip property may sit at any position of the index; it
/// must be a top-level (non-dotted), non-system property that is NOT listed
/// in `required`.
///
/// On an `indexOnly` type the skip set is always every optional property of
/// the index (an index path has no representation for an absent value, so an
/// optional property that did not skip would have nothing to write), every
/// optional property needs a skip index whose skip set is that property
/// alone (so its value is stored whenever the document carries it), and at
/// least one `$createdAt`-free index must remain non-skip to serve as the
/// executed-transition proof index. On a stored type the array may name any
/// subset of the index's optional properties; the others keep the null
/// layout. The doc-type-level validation enforces all of this. Meta-schema
/// v3+ (protocol version 14).
pub const SKIP_IF_ABSENT: &str = "skipIfAbsent";
/// Index-level keyword making the index sum **the count of another index**:
/// it names an index of the same indexOnly document type, the *source*, and
/// keeps, per group of its own properties, one counter holding the number of
/// the source's entries in that group, with no entry per document. The source
/// keeps the members; this index keeps their count at another grouping.
///
/// Each counter is a `SumItem` in the tree of the index's last property,
/// rewritten in place by every create and delete. In that tree a group counts
/// one and adds its counter to the sum, so the trees count groups and sum the
/// source's entries in them. A count query over the index reads those sums,
/// the source's entries, as does a sum query (which names the source index
/// for the summed value), and the average is the entries per group.
///
/// The sums are lossless: the source must hold every document exactly once
/// (it keeps entries, skips nothing, outlives no delete and involves no
/// `$createdAt`), every source property must be a property of this index, and
/// every other property of this index must be fixed by the source's values
/// (a `where` referring value of a reference a source property holds, to a
/// value that can never change). A group here therefore holds exactly the
/// documents of one source group, and its counter always equals that group's
/// entry count. A typed array fixed so (a `where` equality with a referenced
/// typed array) puts every document of a source group under each element of
/// one list: each element's group holds the whole source group, and its
/// counter moves with every document of it. Needs `rangeSummable: true` (the level holding the counters
/// must be a sum tree); takes no `terminal`, `summable` or `averageable`. The
/// parser checks the index-local rules, `apply_index_only` the ones that need
/// the document type, and the contract-level validation the ones that need
/// the referenced type. Meta-schema v3+ (protocol version 14).
pub const SUMMABLE_OFF_COUNT_INDEX: &str = "summableOffCountIndex";

/// A conversion of the `resolution` a contested index declares, one generation of
/// [`ContestedIndexResolution::try_from_schema_value`].
pub(crate) type ContestedResolutionReader =
    fn(u8) -> Result<ContestedIndexResolution, ProtocolError>;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Ord, PartialOrd)]
#[cfg_attr(feature = "serde-conversion", derive(Serialize, Deserialize))]
pub enum ContestedIndexResolution {
    /// Masternodes and evonodes vote for a contender, abstain, or lock the value so nobody
    /// gets it. This is the DPNS rule.
    MasternodeVote = 0,
    /// Masternodes and evonodes vote for a contender or abstain; there is no Lock choice,
    /// so the contest always ends with a winner. A contest whose join window closes with a
    /// single contender is awarded at once, without the vote window. Meta-schema v3+
    /// (protocol version 14).
    MasternodeVoteNoLocking = 1,
    /// Masternodes and evonodes vote for a contender, abstain, or lock, as under
    /// [`MasternodeVote`](Self::MasternodeVote), but each document entered for the index
    /// values is a contender of its own, kept and named by its document id where the other
    /// resolutions keep and name a contender by its owner's id. An identity may therefore
    /// enter several documents, and a vote towards a contender names a document. Read from
    /// a schema by [`try_from_schema_value`](Self::try_from_schema_value) version 0
    /// (protocol version 15); [`TryFrom<u8>`] does not know it.
    MasternodeVoteOnDocuments = 2,
}

impl ContestedIndexResolution {
    /// Reads the `resolution` a contested index declares in a document schema, as
    /// `platform_version` reads it (`parse_contested_documents_resolution`). `None`, every
    /// protocol version before 15, converts the value as [`TryFrom<u8>`] always did, with
    /// its error for a value it does not know. Version 0 (protocol version 15) also reads
    /// 2 as [`MasternodeVoteOnDocuments`](Self::MasternodeVoteOnDocuments).
    ///
    /// # Errors
    ///
    /// The conversion's own error for an unknown resolution, and
    /// [`ProtocolError::UnknownVersionMismatch`] for a version of the method this build
    /// does not have.
    pub fn try_from_schema_value(
        value: u8,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        Self::schema_value_reader(platform_version)?(value)
    }

    /// The conversion [`try_from_schema_value`](Self::try_from_schema_value) dispatches to
    /// for `platform_version`, for a parser that reads the version table once and then the
    /// resolution of each index.
    pub(crate) fn schema_value_reader(
        platform_version: &PlatformVersion,
    ) -> Result<ContestedResolutionReader, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .schema
            .parse_contested_documents_resolution
        {
            None => Ok(Self::try_from),
            Some(0) => Ok(Self::try_from_schema_value_v0),
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "ContestedIndexResolution::try_from_schema_value".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    /// Version 0: the resolutions [`TryFrom<u8>`] knows, and 2, the vote among documents.
    fn try_from_schema_value_v0(value: u8) -> Result<Self, ProtocolError> {
        match value {
            2 => Ok(ContestedIndexResolution::MasternodeVoteOnDocuments),
            value => Self::try_from(value),
        }
    }

    /// Whether each document entered is a contender of its own, named by its document id
    /// ([`MasternodeVoteOnDocuments`](Self::MasternodeVoteOnDocuments)), instead of each
    /// identity being one, named by its id.
    pub fn contenders_are_documents(&self) -> bool {
        matches!(self, ContestedIndexResolution::MasternodeVoteOnDocuments)
    }

    /// The id a contest keeps and names a contender by: the document's under
    /// [`MasternodeVoteOnDocuments`](Self::MasternodeVoteOnDocuments), its owner's under
    /// every other resolution.
    pub fn contender_id(&self, owner_id: Identifier, document_id: Identifier) -> Identifier {
        if self.contenders_are_documents() {
            document_id
        } else {
            owner_id
        }
    }
}

impl TryFrom<u8> for ContestedIndexResolution {
    type Error = ProtocolError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(MasternodeVote),
            1 => Ok(ContestedIndexResolution::MasternodeVoteNoLocking),
            value => Err(ProtocolError::UnknownStorageKeyRequirements(format!(
                "contested index resolution unknown: {}",
                value
            ))),
        }
    }
}

#[repr(u8)]
#[derive(Debug)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(
        into = "ContestedIndexFieldMatchRepr",
        from = "ContestedIndexFieldMatchRepr"
    )
)]
pub enum ContestedIndexFieldMatch {
    Regex(LazyRegex),
    PositiveIntegerMatch(u128),
}

// Internal-`$type` serde shape with a uniform `value` payload, via a
// struct-variant Repr (tuple variants can't auto-internal-tag). `LazyRegex`
// round-trips as a bare string; the `u128` uses `json_safe_u128_content` rather
// than the plain `json_safe_u128` because internal tagging buffers the map
// through serde's `Content`, which can't hold a `u128` — see that helper's docs.
#[cfg(feature = "serde-conversion")]
#[derive(Serialize, Deserialize)]
#[serde(tag = "$type", rename_all = "camelCase")]
enum ContestedIndexFieldMatchRepr {
    Regex {
        value: LazyRegex,
    },
    PositiveIntegerMatch {
        #[serde(with = "crate::serialization::json_safe_u128_content")]
        value: u128,
    },
}

#[cfg(feature = "serde-conversion")]
impl From<ContestedIndexFieldMatch> for ContestedIndexFieldMatchRepr {
    fn from(m: ContestedIndexFieldMatch) -> Self {
        match m {
            ContestedIndexFieldMatch::Regex(value) => Self::Regex { value },
            ContestedIndexFieldMatch::PositiveIntegerMatch(value) => {
                Self::PositiveIntegerMatch { value }
            }
        }
    }
}

#[cfg(feature = "serde-conversion")]
impl From<ContestedIndexFieldMatchRepr> for ContestedIndexFieldMatch {
    fn from(r: ContestedIndexFieldMatchRepr) -> Self {
        match r {
            ContestedIndexFieldMatchRepr::Regex { value } => Self::Regex(value),
            ContestedIndexFieldMatchRepr::PositiveIntegerMatch { value } => {
                Self::PositiveIntegerMatch(value)
            }
        }
    }
}

/// When the build of a document type from its typed definition compiles the patterns its
/// contested indexes match values against.
///
/// A build with the `validation` feature compiles each pattern as it reads the index and
/// refuses one that does not compile, whether or not it applies the rules of registration:
/// that is the build of a contract a transition carries, in a mempool and in a block, and of
/// a contract a node reads from its state. A reader of stored bytes nothing has authenticated
/// yet, a proof's item before the proof is checked against a signed root, must compile
/// nothing they name, since no rule has bounded how many patterns such bytes hold or what
/// each takes to compile. It leaves every pattern to its first match ([`LazyRegex`]), where
/// one that does not compile matches nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContestedPatterns {
    /// Compiled as the index is read, and refused where one does not compile.
    CompiledOnBuild,
    /// Left uncompiled until a value is first matched against one.
    CompiledOnFirstMatch,
}

#[derive(Debug, Clone)]
#[cfg_attr(
    feature = "serde-conversion",
    derive(Serialize, Deserialize),
    serde(from = "String", into = "String")
)]
pub struct LazyRegex {
    /// The compiled pattern, or `None` for a pattern that does not compile.
    regex: OnceLock<Option<Regex>>,
    /// How large the pattern is, read from its syntax the first time it is asked for, or
    /// `None` for a pattern that does not parse. Reading it compiles nothing.
    #[cfg(feature = "validation")]
    size: OnceLock<Option<PatternSize>>,
    regex_str: String,
}

#[cfg(feature = "serde-conversion")]
impl From<String> for LazyRegex {
    fn from(regex_str: String) -> Self {
        LazyRegex::new(regex_str)
    }
}

#[cfg(feature = "serde-conversion")]
impl From<LazyRegex> for String {
    fn from(value: LazyRegex) -> Self {
        value.regex_str
    }
}

impl LazyRegex {
    pub fn new(regex_str: String) -> Self {
        LazyRegex {
            regex: OnceLock::new(),
            #[cfg(feature = "validation")]
            size: OnceLock::new(),
            regex_str,
        }
    }

    /// How large the pattern is, which matching a text against it is charged by, or `None`
    /// for one that does not parse and so matches nothing.
    #[cfg(feature = "validation")]
    pub(in crate::data_contract) fn size(&self) -> Option<PatternSize> {
        *self
            .size
            .get_or_init(|| PatternSize::of_index_pattern(&self.regex_str))
    }

    /// Whether `string` matches the pattern, compiled on first use. A pattern that does not
    /// compile matches nothing: consensus never holds one, since registration refuses it, so
    /// only a contract registration never checked reaches it, one parsed without validation by
    /// a client or read back from a forged proof, and the network refuses what that contract's
    /// contested documents would need.
    pub fn is_match(&self, string: &str) -> bool {
        self.regex
            .get_or_init(|| Regex::new(&self.regex_str).ok())
            .as_ref()
            .is_some_and(|regex| regex.is_match(string))
    }

    pub fn as_str(&self) -> &str {
        self.regex_str.as_str()
    }

    /// Whether the pattern has been compiled yet, which happens on its first match.
    pub fn is_compiled(&self) -> bool {
        self.regex.get().is_some_and(|compiled| compiled.is_some())
    }
}

// Manual Serialize/Deserialize impls deleted in Phase D step 11.
// The previous custom Serialize emitted PascalCase variant tags
// (`{"Regex": ...}`) while the custom Deserialize expected snake_case
// (`{"regex": ...}`) — non-round-trippable. The replacement uses serde
// `rename_all = "camelCase"` matching the rest of the codebase's
// JSON wire-shape convention. `LazyRegex` round-trips as a plain
// string via `serde(from = "String", into = "String")` above.

#[allow(clippy::non_canonical_partial_ord_impl)]
impl PartialOrd for ContestedIndexFieldMatch {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        use ContestedIndexFieldMatch::*;
        match (self, other) {
            // Comparing two integers
            (PositiveIntegerMatch(a), PositiveIntegerMatch(b)) => a.partial_cmp(b),

            // Arbitrarily decide that any Regex is less than any PositiveIntegerMatch
            (Regex(_), PositiveIntegerMatch(_)) => Some(Ordering::Less),
            (PositiveIntegerMatch(_), Regex(_)) => Some(Ordering::Greater),

            // Comparing Regex with Regex, perhaps based on pattern length
            (Regex(a), Regex(b)) => a.as_str().len().partial_cmp(&b.as_str().len()),
        }
    }
}

impl Ord for ContestedIndexFieldMatch {
    fn cmp(&self, other: &Self) -> Ordering {
        use ContestedIndexFieldMatch::*;
        match (self, other) {
            // Directly compare integers
            (PositiveIntegerMatch(a), PositiveIntegerMatch(b)) => a.cmp(b),

            // Compare Regex based on pattern string length
            (Regex(a), Regex(b)) => a.as_str().len().cmp(&b.as_str().len()),

            // Regex is considered less than a positive integer
            (Regex(_), PositiveIntegerMatch(_)) => Ordering::Less,
            (PositiveIntegerMatch(_), Regex(_)) => Ordering::Greater,
        }
    }
}

impl Clone for ContestedIndexFieldMatch {
    fn clone(&self) -> Self {
        match self {
            ContestedIndexFieldMatch::Regex(regex) => {
                ContestedIndexFieldMatch::Regex(regex.clone())
            }
            ContestedIndexFieldMatch::PositiveIntegerMatch(int) => {
                ContestedIndexFieldMatch::PositiveIntegerMatch(*int)
            }
        }
    }
}

impl PartialEq for ContestedIndexFieldMatch {
    fn eq(&self, other: &Self) -> bool {
        match self {
            ContestedIndexFieldMatch::Regex(regex) => match other {
                ContestedIndexFieldMatch::Regex(other_regex) => {
                    regex.as_str() == other_regex.as_str()
                }
                _ => false,
            },
            ContestedIndexFieldMatch::PositiveIntegerMatch(int) => match other {
                ContestedIndexFieldMatch::PositiveIntegerMatch(other_int) => int == other_int,
                _ => false,
            },
        }
    }
}

impl Eq for ContestedIndexFieldMatch {}

impl ContestedIndexFieldMatch {
    pub fn matches(&self, value: &Value) -> bool {
        match self {
            ContestedIndexFieldMatch::Regex(regex) => {
                if let Some(string) = value.as_str() {
                    regex.is_match(string)
                } else {
                    false
                }
            }
            ContestedIndexFieldMatch::PositiveIntegerMatch(int) => value
                .as_integer::<u128>()
                .map(|i| i == *int)
                .unwrap_or(false),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Ord, PartialOrd)]
#[cfg_attr(feature = "serde-conversion", derive(Serialize, Deserialize))]
pub struct ContestedIndexInformation {
    pub field_matches: BTreeMap<String, ContestedIndexFieldMatch>,
    pub resolution: ContestedIndexResolution,
}

impl Default for ContestedIndexInformation {
    fn default() -> Self {
        ContestedIndexInformation {
            field_matches: BTreeMap::new(),
            resolution: ContestedIndexResolution::MasternodeVote,
        }
    }
}

/// What countable operations the index's tree supports.
///
/// - `NotCountable` — plain `NormalTree`. Counts on this index require enumerating
///   documents (no fast path).
/// - `Countable` — `CountTree`. The total count of documents under any covering
///   equality / `In` prefix is an O(1) read (or O(distinct values) for partial
///   prefixes).
/// - `CountableAllowingOffset` — `ProvableCountTree`. Same total-count semantics
///   as `Countable`, plus every internal node carries the count of its left and
///   right subtrees, so future range / offset queries (e.g. "the next 50 items
///   starting after key X") will be answerable in O(log n) without enumerating.
///
/// `CountableAllowingOffset` is strictly more capable than `Countable` but also
/// strictly more expensive (every node carries count metadata, not just the
/// root). Pick `Countable` when you only need totals; pick
/// `CountableAllowingOffset` when you also need range/offset queries on this
/// index.
///
/// **Note on `unique` indexes.** A unique index stores its terminal as a bare
/// `Reference` at key `[0]` rather than wrapping it in a `CountTree`, so for
/// documents whose indexed fields are *all* non-null the `countable` flag is a
/// no-op at the storage level. It still does meaningful work for **null-bearing**
/// entries: when a document has any null value among the indexed properties,
/// insertion takes the same count-tree branch a non-unique index uses (because
/// uniqueness can't be enforced on null), and the count tree at that path
/// aggregates them. So `Countable` / `CountableAllowingOffset` on a unique index
/// is meaningful exactly when at least one of the indexed properties is
/// optional in the document schema. Counts on all-non-null exact matches still
/// return the correct value (1 if present, 0 if not) because grovedb's
/// `Element::count_value_or_default()` returns 1 for non-`CountTree` elements
/// like `Reference`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Default)]
#[cfg_attr(feature = "serde-conversion", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde-conversion", serde(rename_all = "camelCase"))]
pub enum IndexCountability {
    /// The index uses a plain `NormalTree` and does not support count fast paths.
    #[default]
    NotCountable,
    /// The index uses a `CountTree` — total counts are O(1) via the root count.
    Countable,
    /// The index uses a `ProvableCountTree` — same as `Countable` plus per-node
    /// counts that enable future O(log n) range / offset queries.
    CountableAllowingOffset,
}

impl IndexCountability {
    /// Returns true if this index supports count fast paths (either variant).
    pub fn is_countable(&self) -> bool {
        !matches!(self, Self::NotCountable)
    }

    /// Returns true if this index uses the provable variant (per-node counts,
    /// enabling future range / offset support).
    pub fn allows_offset(&self) -> bool {
        matches!(self, Self::CountableAllowingOffset)
    }
}

/// The levels a ranking keyword's object form names: `{ "at": <property
/// name> }` or `{ "at": [<property names>] }`. `None` for any other value
/// (the boolean form), which the caller reads itself.
fn parse_ranked_at_levels(
    keyword: &str,
    value: &Value,
) -> Result<Option<Vec<String>>, DataContractError> {
    let Some(ranked_map) = value.as_map() else {
        return Ok(None);
    };
    let mut at_levels: Option<Vec<String>> = None;
    for (key_value, field_value) in ranked_map {
        let key = key_value
            .to_str()
            .map_err(|e| DataContractError::ValueDecodingError(e.to_string()))?;
        match key {
            "at" => {
                let levels = if let Some(text) = field_value.as_text() {
                    vec![text.to_owned()]
                } else if let Some(array) = field_value.as_array() {
                    array
                        .iter()
                        .map(|element| {
                            element.as_text().map(|text| text.to_owned()).ok_or(
                                DataContractError::ValueWrongType(format!(
                                    "{keyword}.at array elements should be strings naming \
                                     index properties"
                                )),
                            )
                        })
                        .collect::<Result<Vec<_>, _>>()?
                } else {
                    return Err(DataContractError::ValueWrongType(format!(
                        "{keyword}.at should be a string naming an index property, or an \
                         array of them"
                    )));
                };
                at_levels = Some(levels);
            }
            other => {
                return Err(DataContractError::InvalidContractStructure(format!(
                    "unexpected {keyword} field: {other}"
                )));
            }
        }
    }
    let at_levels = at_levels.ok_or(DataContractError::InvalidContractStructure(format!(
        "{keyword}'s object form requires an `at` field naming the index property (or \
         properties) whose levels carry the ranking"
    )))?;
    checked_ranked_at_levels(keyword, at_levels).map(Some)
}

/// The levels the object form of a ranked keyword names, refused when it names none or names
/// one by an empty string.
fn checked_ranked_at_levels(
    keyword: &str,
    at_levels: Vec<String>,
) -> Result<Vec<String>, DataContractError> {
    if at_levels.is_empty() {
        return Err(DataContractError::InvalidContractStructure(format!(
            "{keyword}.at must name at least one property; an empty array names nothing"
        )));
    }
    if at_levels.iter().any(|at| at.is_empty()) {
        return Err(DataContractError::InvalidContractStructure(format!(
            "{keyword}.at must name a property; an empty string names nothing"
        )));
    }
    Ok(at_levels)
}

/// The refusal of a contested index resolved by a masternode vote without locking, in a grammar
/// that does not admit that resolution.
fn no_locking_resolution_not_admitted() -> DataContractError {
    DataContractError::InvalidContractStructure(
        "contested index resolution 1 (masternode vote without locking) requires document type schema generation 3 (protocol version 14)"
            .to_string(),
    )
}

/// The components of a `terminal`, refused when it names none, names one by an empty string
/// or names one twice.
fn checked_terminal(components: Vec<String>) -> Result<Vec<String>, DataContractError> {
    if components.is_empty() {
        return Err(DataContractError::InvalidContractStructure(
            "terminal must name at least one property".to_string(),
        ));
    }
    if components.iter().any(|component| component.is_empty()) {
        return Err(DataContractError::InvalidContractStructure(
            "terminal must name a property; an empty string names nothing".to_string(),
        ));
    }
    for (position, component) in components.iter().enumerate() {
        if components[..position].contains(component) {
            return Err(DataContractError::InvalidContractStructure(format!(
                "terminal lists property \"{}\" twice",
                component
            )));
        }
    }
    Ok(components)
}

/// Resolves the levels a ranking keyword's `at` names against the index's
/// properties: whether it names the last property (the terminal ranking,
/// folded into the keyword's boolean), and the other levels in
/// index-property order, so two spellings of one declaration parse alike.
fn resolve_ranked_at_levels(
    keyword: &str,
    levels: Vec<String>,
    index_properties: &[IndexProperty],
) -> Result<(bool, Vec<String>), DataContractError> {
    for (position, at) in levels.iter().enumerate() {
        if levels[..position].contains(at) {
            return Err(DataContractError::InvalidContractStructure(format!(
                "{keyword}.at names \"{at}\" twice; each level is one ranking"
            )));
        }
    }
    let mut ranks_terminal = false;
    let mut at_positions: Vec<(usize, String)> = Vec::new();
    for at in levels {
        let Some(position) = index_properties
            .iter()
            .position(|property| property.name == at)
        else {
            return Err(DataContractError::InvalidContractStructure(format!(
                "{keyword}.at (\"{at}\") must name one of the index's properties; the ranking \
                 is placed at that property's level"
            )));
        };
        if position + 1 == index_properties.len() {
            ranks_terminal = true;
        } else {
            at_positions.push((position, at));
        }
    }
    at_positions.sort_by_key(|(position, _)| *position);
    Ok((
        ranks_terminal,
        at_positions.into_iter().map(|(_, at)| at).collect(),
    ))
}

/// The keywords of an index as they are read, each on its own and none yet weighed against
/// another: what [`Index::parse_value_map`] reads off a schema, in the order the schema writes
/// its keys, and what a typed definition holds in its fields. [`Index::from_declared`] makes
/// the index of it.
struct DeclaredIndex {
    unique: bool,
    null_searchable: bool,
    name: Option<String>,
    contested_index: Option<ContestedIndexInformation>,
    index_properties: Vec<IndexProperty>,
    countable: IndexCountability,
    countable_was_explicit: bool,
    range_countable: bool,
    range_countable_was_explicit: bool,
    summable: Option<String>,
    range_summable: bool,
    range_summable_was_explicit: bool,
    averageable: Option<String>,
    range_averageable: bool,
    ranked_countable: Ranking,
    ranked_summable: Ranking,
    ranked_averageable: Ranking,
    time_range: Option<TimeRangeTransform>,
    integer_range: Option<IntegerRangeTransform>,
    terminal: Option<Vec<String>>,
    preallocated: bool,
    outlives_delete: bool,
    skip_if_absent: bool,
    skip_if_absent_properties: Vec<String>,
    summable_off_count_index: Option<String>,
}

/// One ranking keyword's declaration: its boolean form, or the levels its
/// `{ "at": … }` object form names, held raw until the property list is
/// parsed. A repeated key keeps its last spelling, as the meta-schema's JSON
/// view does: each parse replaces the whole value.
enum Ranking {
    Flag(bool),
    At(Vec<String>),
}

impl Ranking {
    fn parse(keyword: &str, value: &Value) -> Result<Self, DataContractError> {
        if let Some(at_levels) = parse_ranked_at_levels(keyword, value)? {
            return Ok(Ranking::At(at_levels));
        }
        value.as_bool().map(Ranking::Flag).ok_or_else(|| {
            DataContractError::ValueWrongType(format!(
                "{keyword} value must be a boolean or a map with an `at` field"
            ))
        })
    }

    fn is_object_form(&self) -> bool {
        matches!(self, Ranking::At(_))
    }

    /// Whether the ranking covers the last property, and the other levels it
    /// names in index-property order ([`resolve_ranked_at_levels`]); the
    /// boolean form names no other level.
    fn resolve(
        self,
        keyword: &str,
        index_properties: &[IndexProperty],
    ) -> Result<(bool, Vec<String>), DataContractError> {
        match self {
            Ranking::Flag(ranks_terminal) => Ok((ranks_terminal, Vec::new())),
            Ranking::At(levels) => resolve_ranked_at_levels(keyword, levels, index_properties),
        }
    }
}

/// Deserializer for [`Index::ranked_countable_at`] that accepts, besides
/// the current array-of-names form, the two legacy spellings the field
/// had while it was an `Option<String>`: `null` (→ empty) and a bare
/// string (→ a one-name vector). Serialization always emits the array
/// form; this only widens what deserializes.
#[cfg(feature = "serde-conversion")]
fn deserialize_ranked_countable_at<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum RankedCountableAtCompat {
        Many(Vec<String>),
        One(String),
    }
    Ok(
        match Option::<RankedCountableAtCompat>::deserialize(deserializer)? {
            None => Vec::new(),
            Some(RankedCountableAtCompat::One(level)) => vec![level],
            Some(RankedCountableAtCompat::Many(levels)) => levels,
        },
    )
}

/// Deserializer for [`Index::terminal`] accepting `null`, a bare property
/// name (the single-component form, and the only spelling the field had
/// while it was an `Option<String>`) and an array of names (the composite
/// form). Serialization always emits the array form.
#[cfg(feature = "serde-conversion")]
fn deserialize_terminal<'de, D>(deserializer: D) -> Result<Option<Vec<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum TerminalCompat {
        Many(Vec<String>),
        One(String),
    }
    Ok(match Option::<TerminalCompat>::deserialize(deserializer)? {
        None => None,
        Some(TerminalCompat::One(name)) => Some(vec![name]),
        Some(TerminalCompat::Many(names)) => Some(names),
    })
}

/// Whether `fields`, all terminal components, appear in the terminal's
/// declared order: one member key sorts by its components in that order,
/// so a walk over member keys can implement no other ordering. The terminal
/// route additionally requires the run to be contiguous after the
/// equality-bound components; the matcher only refuses what no index walk
/// could serve, so another index may still take the query.
fn follows_component_order(components: &[String], fields: &[&str]) -> bool {
    let position_of = |field: &str| components.iter().position(|component| component == field);
    fields
        .windows(2)
        .all(|pair| match (position_of(pair[0]), position_of(pair[1])) {
            (Some(earlier), Some(later)) => earlier < later,
            _ => false,
        })
}

/// The storage key of a flat indexOnly index's level (an index with no
/// prefix `properties`): a zero byte followed by each terminal component
/// name, every name preceded by a zero byte. Property names never contain a
/// zero byte, so a flat level can never collide with a property-name tree:
/// a flat `["$ownerId"]` terminal keys `"\0$ownerId"`, beside the
/// `"$ownerId"` property-name tree a prefixed index may own in the same
/// document type. Every place that turns a flat index into a GroveDB path
/// segment — contract setup, the document walkers (via `IndexLevel`), the
/// uniqueness and delete probes, query path derivation, synthesis and proof
/// verification — derives it through this function.
pub fn flat_level_key_for(components: &[String]) -> String {
    let mut key = String::with_capacity(components.iter().map(|c| c.len() + 1).sum());
    for component in components {
        key.push('\0');
        key.push_str(component);
    }
    key
}

/// Whether an index-structure level key names a flat index's level (see
/// [`flat_level_key_for`]) rather than a property-name or grid-qualified
/// tree.
pub fn is_flat_level_key(level_key: &str) -> bool {
    level_key.starts_with('\0')
}

// Indices documentation:  https://dashplatform.readme.io/docs/reference-data-contracts#document-indices
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "serde-conversion", derive(Serialize, Deserialize))]
pub struct Index {
    pub name: String,
    pub properties: Vec<IndexProperty>,
    pub unique: bool,
    /// Null searchable indicates what to do if all members of the index are null
    /// If this is set to false then we do not insert references which makes such items non-searchable
    pub null_searchable: bool,
    /// Contested indexes are useful when a resource is considered valuable
    pub contested_index: Option<ContestedIndexInformation>,
    /// Whether and how the index supports count fast paths. See
    /// [`IndexCountability`].
    //
    // `serde(default)` on this and the three fields below: they were added
    // after the struct's serde shape was already in the wild (#3623 count
    // fields, #3661 sum fields), so JSON serialized before then must still
    // deserialize.
    #[cfg_attr(feature = "serde-conversion", serde(default))]
    pub countable: IndexCountability,
    /// Whether the index supports O(log n) count queries over a *range* of
    /// values for the index's last property (the terminator). The flag
    /// only affects the storage layout at the last property level — all
    /// preceding (prefix) properties keep their default tree shape:
    /// - The property-name tree at the *last* property (whose keys are
    ///   that property's distinct values) is stored as a
    ///   `ProvableCountTree`, so range queries over distinct values can
    ///   be answered by walking the boundary in O(log n).
    /// - Each value tree under it is stored as a `CountTree`, so the
    ///   property-name aggregate sums per-value counts cleanly.
    /// - Sibling continuations inside each value tree (compound-index
    ///   suffixes) are wrapped with `Element::NonCounted` so their counts
    ///   do not pollute the value tree's count.
    ///
    /// `range_countable: true` implies a countable index: an omitted
    /// `countable` is promoted to `Countable`, an explicit
    /// `CountableAllowingOffset` is kept (it still picks the value level's
    /// tree), and an explicit `NotCountable` is rejected as a contradiction.
    /// Meta-schema v3 and later; earlier generations require an explicit
    /// countable `countable`.
    #[cfg_attr(feature = "serde-conversion", serde(default))]
    pub range_countable: bool,
    /// When set to `Some(property_name)`, this index's value-tree is laid out
    /// as a `SumTree` (or `CountSumTree` if [`Index::countable`] is also set
    /// and [`Index::range_summable`] is false) and every reference under the
    /// index path carries an `ItemWithSumItem` contribution equal to the
    /// document's named-property value at insert time. The named property
    /// must be `type: integer` and listed in the document type's `required`
    /// array (the validator enforces this at contract creation), and must
    /// match the doctype-level
    /// [`DocumentTypeV2::documents_summable`] when both are set.
    ///
    /// O(1) `sum(named_property) WHERE <index_properties_exactly_covered>`
    /// queries land on this index. See
    /// `book/src/drive/document-sum-trees.md` and
    /// `book/src/drive/sum-index-examples.md` for the worked example.
    ///
    /// **Note on `unique` indexes.** Same caveat as
    /// [`IndexCountability::Countable`] on a unique index: the storage
    /// effect is a no-op for documents whose indexed fields are *all*
    /// non-null (the terminal is a bare reference at key `[0]`), and it
    /// does meaningful sum-aggregation work only for null-bearing entries
    /// (which take the same sum-tree branch a non-unique index uses).
    #[cfg_attr(feature = "serde-conversion", serde(default))]
    pub summable: Option<String>,
    /// When `true`, this index supports O(log n) range-sum queries on its
    /// last property. The storage-layout effect mirrors
    /// [`Index::range_countable`] but on the sum surface:
    /// - The property-name level (the level *above* the last property's
    ///   value-tree level) is laid out as a `ProvableSumTree`, so range
    ///   queries over the last property's distinct values can be answered
    ///   by walking the boundary nodes' committed sub-sums in O(log n).
    /// - Each value tree under it is laid out as a `SumTree` (so the
    ///   property-name aggregate combines per-value sums cleanly).
    /// - Sibling continuations inside each value tree (compound-index
    ///   suffixes) are wrapped with `Element::NonCountedItemWithSumItem`
    ///   so their sums don't pollute the value tree's running sum.
    ///
    /// `range_summable: true` requires `summable` to be `Some` (it's
    /// additive on top of summable, not a replacement), or the index to be a
    /// `summableOffCountIndex` index, whose counters are what it sums. Mutually
    /// compatible with `countable` and `range_countable` — combining
    /// the flags promotes the tree to a `ProvableCountSumTree` so a
    /// single tree carries both metrics. The dispatcher in
    /// `packages/rs-drive/src/drive/document/primary_key_tree_type.rs`
    /// picks the appropriate variant.
    #[cfg_attr(feature = "serde-conversion", serde(default))]
    pub range_summable: bool,
    /// When `true`, this index's **terminal property-name tree** (the level
    /// whose children are the last index property's value trees — i.e. one
    /// child per group) is upgraded from its `Provable*` form to the matching
    /// *indexed* tree, gaining an ordered secondary tree on the **Count** axis.
    /// That secondary tree is keyed by each group's document count, so
    /// "top / bottom K groups by count" is answerable in O(log n + k) with a
    /// proof instead of enumerating every group.
    ///
    /// The indexed primary is a byte-compatible mirror of the tree it replaces,
    /// so per-value range reads keep working against it; a range total
    /// (`AggregateCountOnRange` &co.) does not, so Drive refuses one through
    /// any index whose path passes through a ranked level.
    ///
    /// `ranked_countable: true` requires [`Index::range_countable`] (which in
    /// turn requires [`Index::countable`]): the ranking secondary is built from
    /// the per-group counts the range-count layout already maintains.
    ///
    /// See `book/src/drive/document-ranked-trees.md` and
    /// `book/src/drive/ranked-index-examples.md` for the worked example.
    //
    // `serde(default)`: added after the struct's serde shape was in the wild
    // (see the note on `countable` above), so pre-existing JSON must still
    // deserialize.
    #[cfg_attr(feature = "serde-conversion", serde(default))]
    pub ranked_countable: bool,
    /// When `Some`, the Count ranking axis is placed at the named **prefix**
    /// property's level instead of the terminal one: that property-name tree
    /// (whose children are the property's distinct values, each holding the
    /// whole index subtree beneath it) becomes the indexed tree, and its
    /// secondary is keyed by each value's **whole-subtree** document count. So
    /// on `[hashtag, postId]`, `rankedCountable: { "at": "hashtag" }` ranks
    /// hashtags by total document count across all their posts, where the
    /// terminal form (`rankedCountable: true`) ranks a pinned hashtag's posts
    /// by direct member count.
    ///
    /// Parsed from the object form `rankedCountable: { "at": … }` — one
    /// property name or an array of them. Each named property must be one of
    /// the index's properties; naming the *last* property is canonicalized to
    /// the terminal form ([`Index::ranked_countable`] `= true`), so this
    /// vector holds only non-terminal levels, in index-property order
    /// (canonical, whatever order the contract spelled them in). ANY subset
    /// of levels may be ranked — `{ "at": ["tag", "region", "postId"] }` on
    /// `[tag, region, postId]` ranks every level — with each deeper ranked
    /// tree living inside the chain as a contributing child, its count
    /// flowing up through every ranked level above it. Mutually exclusive
    /// with the other ranking axes (`rankedSummable` / `rankedAverageable`)
    /// — the subtree count chain the prefix levels rank by cannot carry a
    /// sum axis — except on a `summableOffCountIndex` index, whose counters
    /// carry sums up every ranked level (and counts too where an average
    /// ranking lays a count-and-sum chain). There a document count is its
    /// sums, so the parser merges `rankedCountable` into the Sum ranking
    /// ([`Index::ranked_summable`] / [`Index::ranked_summable_at`]): on such
    /// an index this field and its boolean stay empty.
    ///
    /// Requires [`Index::range_countable`], like the terminal form. Levels
    /// from the named property down to the terminal are laid out
    /// count-bearing so every insert/delete propagates its delta up to the
    /// prefix level's secondary (see `IndexLevel` for the per-level stamps).
    //
    // `serde(default)`: added after the struct's serde shape was in the wild
    // (see the note on `countable` above), so pre-existing JSON must still
    // deserialize. The custom deserializer additionally accepts the two
    // spellings the field had while it was an `Option<String>` — `null`
    // and a bare string — which derived `Vec` deserialization would
    // reject; `serde(default)` alone only covers an absent key.
    #[cfg_attr(
        feature = "serde-conversion",
        serde(default, deserialize_with = "deserialize_ranked_countable_at")
    )]
    pub ranked_countable_at: Vec<String>,
    /// Sum-axis counterpart of [`Index::ranked_countable`]: the terminal
    /// property-name tree gains an ordered secondary keyed by each group's sum
    /// of the [`Index::summable`] property (on a `summableOffCountIndex`
    /// index, of the source index's entries, which is also where its
    /// `rankedCountable` lands), making "top / bottom K groups by sum"
    /// O(log n + k) with a proof.
    ///
    /// Requires [`Index::range_summable`] (which in turn requires
    /// [`Index::summable`], or a `summableOffCountIndex` index).
    ///
    /// See `book/src/drive/document-ranked-trees.md` and
    /// `book/src/drive/ranked-index-examples.md` for the worked example.
    #[cfg_attr(feature = "serde-conversion", serde(default))]
    pub ranked_summable: bool,
    /// Average-axis counterpart of [`Index::ranked_countable`]: the terminal
    /// property-name tree gains an ordered secondary keyed by each group's
    /// average — stored as the (count, sum) pair the client divides, same
    /// no-server-division rule the average query surface already follows.
    ///
    /// Requires `rangeAverageable` *semantics*: both [`Index::range_countable`]
    /// and [`Index::range_summable`], however they were declared (via the
    /// `rangeAverageable` / `averageable` sugar or the explicit
    /// `countable` + `summable` + `rangeCountable` + `rangeSummable` longhand).
    ///
    /// The three ranking axes are **independent**: `ranked_averageable` does
    /// NOT imply `ranked_countable` or `ranked_summable`. Each axis costs its
    /// own ordered secondary tree, so each is opted into explicitly.
    ///
    /// See `book/src/drive/document-ranked-trees.md` and
    /// `book/src/drive/ranked-index-examples.md` for the worked example.
    #[cfg_attr(feature = "serde-conversion", serde(default))]
    pub ranked_averageable: bool,
    /// The non-terminal levels the Sum axis ranks at: `rankedSummable`'s
    /// object form `{ "at": … }`, with the terminal level folded into
    /// [`Self::ranked_summable`], exactly as [`Self::ranked_countable_at`]
    /// does for the Count axis. Only a [`Self::summable_off_count_index`]
    /// index takes it: its chain carries the counters' sums up to each named
    /// level. In index-property order.
    #[cfg_attr(feature = "serde-conversion", serde(default))]
    pub ranked_summable_at: Vec<String>,
    /// The non-terminal levels the Avg axis ranks at, as
    /// [`Self::ranked_summable_at`] is for the Sum axis. Only a
    /// [`Self::summable_off_count_index`] index takes it.
    #[cfg_attr(feature = "serde-conversion", serde(default))]
    pub ranked_averageable_at: Vec<String>,
    /// When set, the index's first property is a timestamp that is bucketed
    /// into fixed-length, regularly-spaced (possibly overlapping) time
    /// ranges. The stored key for that property is the range *start* (a
    /// `u64` millisecond timestamp), and a single document is indexed under
    /// every range whose window contains its timestamp. See
    /// [`TimeRangeTransform`]. The named source must be this index's first
    /// property. Part of the meta-schema-v3 grammar (protocol version 14 and
    /// later).
    //
    // `serde(default)`: same reasoning as the ranked axes above — the key was
    // added after the struct's serde shape was in the wild, so pre-existing
    // JSON must still deserialize.
    #[cfg_attr(feature = "serde-conversion", serde(default))]
    pub time_range: Option<TimeRangeTransform>,
    /// When set, the index's first property is an integer that is bucketed
    /// into fixed-length, regularly-spaced (possibly overlapping) value
    /// windows. The stored key for that property is the window *start*,
    /// encoded like the property itself, and a document is indexed under
    /// every window containing its value. See [`IntegerRangeTransform`].
    /// Never set together with [`Self::time_range`]. Part of the
    /// meta-schema-v3 grammar (protocol version 14 and later).
    //
    // `serde(default)`: same reasoning as `time_range`.
    #[cfg_attr(feature = "serde-conversion", serde(default))]
    pub integer_range: Option<IntegerRangeTransform>,
    /// On an `indexOnly` document type, the property — or the ordered list
    /// of properties, for a composite terminal — whose encoded value(s),
    /// concatenated, form this index's member key: the terminal key under
    /// the `0` storage marker, sitting exactly where a normal index stores
    /// the document id — except the element is an `Item` instead of a
    /// `Reference`, because there is no primary-storage row to reference.
    /// Each component is `"$ownerId"` or any schema property a prefix
    /// position could carry, keyed by its tree-key encoding; every component
    /// but the last must be fixed width so equality on the leading ones is a
    /// clean key range. An index with no `properties` at all is a *flat*
    /// index: its entries live directly under a level keyed by the terminal's
    /// names ([`flat_level_key_for`]). The doc-type-level validation
    /// (`apply_index_only`) normalizes an omitted value to `["$ownerId"]`,
    /// except on a `summableOffCountIndex` index, which keeps a counter
    /// instead of member entries and takes no terminal, and rejects the
    /// keyword entirely on non-indexOnly document types, so on a parsed
    /// non-indexOnly type this is always `None`.
    //
    // `serde(default)`: added after the struct's serde shape was in the wild
    // (see the note on `countable` above), so pre-existing JSON must still
    // deserialize. The deserializer also accepts the bare-string spelling
    // the field had while it was an `Option<String>`.
    #[cfg_attr(
        feature = "serde-conversion",
        serde(default, deserialize_with = "deserialize_terminal")
    )]
    pub terminal: Option<Vec<String>>,
    /// On an indexOnly document type whose index path is fully determined by
    /// a same-contract `permanentDocument` reference, or a `moderatedDocument`
    /// one whose removal record keeps every key of it (see [`PREALLOCATED`]):
    /// when `true`, inserting a referenced document also creates this index's
    /// dynamic trees for entries referencing it, and deleting the last entry
    /// keeps them (the delete walker skips upward pruning for this index), so
    /// entry insertion cost is uniform from the first entry on and the
    /// referenced document's creator owns the structural storage.
    //
    // `serde(default)`: added after the struct's serde shape was in the wild
    // (see the note on `countable` above), so pre-existing JSON must still
    // deserialize.
    #[cfg_attr(feature = "serde-conversion", serde(default))]
    pub preallocated: bool,
    /// Whether the index's entries outlive a delete of their document (see
    /// [`OUTLIVES_DELETE`]): a delete leaves them to expire with their
    /// window, and a create writes over an entry already there.
    //
    // `serde(default)`: added after the struct's serde shape was in the wild
    // (see the note on `countable` above), so pre-existing JSON must still
    // deserialize.
    #[cfg_attr(feature = "serde-conversion", serde(default))]
    pub outlives_delete: bool,
    /// Whether the index skips documents that omit a property of its skip
    /// set ([`Self::skip_if_absent_properties`]; see [`SKIP_IF_ABSENT`]).
    /// `true` for both spellings of the keyword. A present-but-empty value is
    /// present, and indexes normally.
    //
    // `serde(default)`: added after the struct's serde shape was in the wild
    // (see the note on `countable` above), so pre-existing JSON must still
    // deserialize.
    #[cfg_attr(feature = "serde-conversion", serde(default))]
    pub skip_if_absent: bool,
    /// The skip set of a `skipIfAbsent` index, in index-property order: a
    /// document takes part in the index exactly when it carries every one of
    /// these properties. An indexed typed array (protocol version 14) is in
    /// the skip set of every index naming it, declared or not: a document
    /// whose list is empty or absent has no element to be keyed by. On a
    /// parsed document type the set is therefore empty exactly when
    /// `skip_if_absent` is `false` and the index names no typed array. The
    /// index parser alone cannot resolve
    /// `skipIfAbsent: true` (the set is the index's optional properties, and
    /// optionality is a document-type fact), so it leaves the set empty for
    /// that spelling and the document type parser fills it in before the
    /// index structure is built. Both spellings of one skip set therefore
    /// parse to equal indexes.
    //
    // `serde(default)`: see `skip_if_absent`.
    #[cfg_attr(feature = "serde-conversion", serde(default))]
    pub skip_if_absent_properties: Vec<String>,
    /// The source index of a `summableOffCountIndex` index (see
    /// [`SUMMABLE_OFF_COUNT_INDEX`]): this index keeps, per group, the number
    /// of the source's entries in that group, and no entry per document.
    /// `None` on every other index.
    //
    // `serde(default)`: see `skip_if_absent`.
    #[cfg_attr(feature = "serde-conversion", serde(default))]
    pub summable_off_count_index: Option<String>,
    /// The typed array this index keys a document by the elements of
    /// (protocol version 14), stamped by the document type parser on every
    /// parse, which alone knows the property types. The array is also in
    /// [`Self::skip_if_absent_properties`], declared or not; this says which
    /// member of that set it is, since an element binds the array while a
    /// declared skip property is bound only by a value no missing one can
    /// meet (`index_admissible_for_skip_if_absent`). `None` on every index
    /// that names no typed array.
    //
    // `serde(default)`: see `skip_if_absent`.
    #[cfg_attr(
        feature = "serde-conversion",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub indexed_array: Option<String>,
}

/// Which grammar keywords a document meta-schema generation admits for
/// indexes — the single source of the generation → admission mapping.
/// Both consumers of [`Index::try_from_value_map`]'s admission flags read
/// it: the schema parsers (`try_from_schema`'s per-generation modules)
/// and the registration-cost re-parse. Deriving the flags anywhere else
/// invites the two to drift, and then an index the validator parses is
/// billed nothing (or a rejected one is billed).
#[derive(Clone, Copy)]
pub(crate) struct IndexGrammarAdmissions {
    /// The `ranked*` keyword family (generation 3 and later).
    pub(crate) ranked: bool,
    /// The `timeRange` keyword (generation 3 and later).
    pub(crate) time_range: bool,
    /// The `integerRange` keyword (generation 3 and later).
    pub(crate) integer_range: bool,
    /// The `terminal` keyword (indexOnly document types; generation 3 and
    /// later).
    pub(crate) terminal: bool,
    /// The `preallocated` keyword (indexOnly document types with a
    /// determining refersTo; generation 3 and later).
    pub(crate) preallocated: bool,
    /// The `outlivesDelete` keyword (indexOnly document types, `timeRange`
    /// indexes with a `ttl`; generation 3 and later).
    pub(crate) outlives_delete: bool,
    /// The `skipIfAbsent` keyword (indexOnly document types; generation 3
    /// and later).
    pub(crate) skip_if_absent: bool,
    /// The `summableOffCountIndex` keyword (indexOnly document types;
    /// generation 3 and later).
    pub(crate) summable_off_count_index: bool,
    /// Whether `rangeCountable: true` promotes an omitted `countable` to
    /// `"countable"`, as the doctype-level `rangeCountable` has always
    /// implied `documentsCountable` (generation 3 and later). Earlier
    /// generations reject the omission, and their frozen meta-schemas (v1,
    /// v2) carry a `dependentRequired` row that says the same.
    pub(crate) range_countable_implies_countable: bool,
    /// Whether a contested index may be resolved without a Lock choice
    /// (`"resolution": 1`, [`ContestedIndexResolution::MasternodeVoteNoLocking`]).
    pub(crate) no_locking_resolution: bool,
}

impl IndexGrammarAdmissions {
    /// The admissions for a `document_type_schema` generation. The two
    /// flags currently move together; they stay separate fields because
    /// they are separate grammar admissions — a future generation may
    /// admit one without the other, and then only this mapping changes.
    pub(crate) const fn for_schema_generation(generation: u16) -> Self {
        Self {
            ranked: generation >= 3,
            time_range: generation >= 3,
            integer_range: generation >= 3,
            terminal: generation >= 3,
            preallocated: generation >= 3,
            outlives_delete: generation >= 3,
            skip_if_absent: generation >= 3,
            summable_off_count_index: generation >= 3,
            range_countable_implies_countable: generation >= 3,
            no_locking_resolution: generation >= 3,
        }
    }
}

/// Whether two values of a bucketed timestamp property occupy a common
/// index slot. The stored key for such a property is the bucket *start*,
/// so two different timestamps conflict exactly when they share a
/// containing bucket (a validated unique time-range index has overlap
/// factor 1, so each timestamp has at most one). An epoch-sliver
/// timestamp produces no index entries and so shares no slot; a
/// non-timestamp value is stored under its raw key, so raw equality
/// applies.
fn bucketed_timestamps_conflict(
    transform: &TimeRangeTransform,
    value1: &Value,
    value2: &Value,
) -> bool {
    match (value1.as_integer::<u64>(), value2.as_integer::<u64>()) {
        (Some(timestamp1), Some(timestamp2)) => {
            let buckets2 = transform.containing_buckets(timestamp2);
            transform
                .containing_buckets(timestamp1)
                .iter()
                .any(|bucket| buckets2.contains(bucket))
        }
        _ => value1 == value2,
    }
}

/// Whether two values of an integer-bucketed property occupy a common index
/// slot: they share a containing window (a validated unique integer-range
/// index has overlap factor 1, so each value has one). A non-integer value
/// is stored under its raw key, so raw equality applies.
fn bucketed_integers_conflict(
    transform: &IntegerRangeTransform,
    value1: &Value,
    value2: &Value,
) -> bool {
    match (value1.as_integer::<i128>(), value2.as_integer::<i128>()) {
        (Some(integer1), Some(integer2)) => {
            let starts2 = transform.containing_starts(integer2);
            transform
                .containing_starts(integer1)
                .iter()
                .any(|start| starts2.contains(start))
        }
        _ => value1 == value2,
    }
}

/// The grid a bucketing keyword (`timeRange` or `integerRange`) declares,
/// in its own units, for the rules both kinds share.
struct BucketGridDeclaration<'a> {
    keyword: &'static str,
    source: &'a str,
    range: u64,
    step: u64,
    phase: u64,
}

/// What of the declaring index the shared bucketing rules read.
struct BucketedIndexShape<'a> {
    unique: bool,
    contested: bool,
    any_ranked_axis: bool,
    ranked_countable_at: &'a [String],
    null_searchable: bool,
    index_properties: &'a [IndexProperty],
}

/// The structural rules every bucketing grid obeys, whatever it buckets:
/// one definition, so the `timeRange` and `integerRange` grammars cannot
/// drift apart. Each keyword's parse adds its own rules on top (the time
/// grid's `$createdAt`-only uniqueness, `ttl`, millisecond scaling and phase
/// cap). The rules that need the schema or the platform version (the source
/// property, the overlap cap) live in `try_from_schema`.
fn validate_bucket_grid(
    grid: BucketGridDeclaration,
    index: &BucketedIndexShape,
) -> Result<(), DataContractError> {
    let keyword = grid.keyword;
    // Uniqueness and bucketing only compose when the windows *partition* the
    // values. With `range == step` (overlap factor 1) every document lands
    // in exactly one window, so "at most one document per window per
    // remaining key tuple" is a coherent constraint — one report per author
    // per day, one bid per owner per price band. With `range > step` a single
    // document is indexed under `range / step` window keys at once, so it
    // would occupy the unique slot of several windows while two documents
    // with different values would collide in the windows they happen to
    // share: there is no constraint left to enforce.
    //
    // Compared before the zero-step / multiple checks below because it only
    // reads the declared numbers; a malformed grid still gets its own, more
    // specific rejection there.
    if index.unique && grid.range != grid.step {
        return Err(DataContractError::InvalidContractStructure(format!(
            "a {keyword} index cannot be unique unless range equals step (non-overlapping \
             windows): with overlapping windows one document is indexed under several bucket \
             keys at once, which uniqueness cannot express"
        )));
    }
    if index.contested {
        return Err(DataContractError::InvalidContractStructure(format!(
            "a {keyword} index cannot be a contested resource"
        )));
    }
    // Ranked axes compose with bucketing BELOW the bucketed level: a ranked
    // level's per-prefix secondaries live inside their prefix's subtree, and
    // a window start is just another prefix value — within any single
    // window's subtree a document appears exactly once, so per-window
    // rankings are exact regardless of window overlap (a document in several
    // windows raises each window's own honest aggregate; that is the meaning
    // of overlapping windows, not double counting). Ranked queries pin the
    // window the same way they pin every other leading property — through a
    // resolved window selection.
    //
    // What has no designed semantics yet is ranking the bucketed level
    // ITSELF — ordering the windows by their aggregates. That needs its own
    // routing shape (no prefix pin above the first level, a grid named by
    // the query), so exactly that is still rejected, in its two spellings:
    // - every ranked flag ranks the terminal level, so on a single-property
    //   bucketed index the only rankable level IS the bucketed one;
    // - an `at` chain naming the grid's source ranks the bucketed level
    //   explicitly.
    if index.any_ranked_axis && index.index_properties.len() == 1 {
        return Err(DataContractError::InvalidContractStructure(format!(
            "a single-property {keyword} index cannot be ranked: its only level is the bucketed \
             one, and ranking the windows themselves (ordering bucket starts by their \
             aggregates) is not supported yet — add the property to rank below the bucketed \
             property, e.g. [bucketed property, hashtag]"
        )));
    }
    if index.ranked_countable_at.iter().any(|at| at == grid.source) {
        return Err(DataContractError::InvalidContractStructure(format!(
            "rankedCountable.at cannot name \"{}\", a {keyword} index's bucketed source: \
             ranking the windows themselves (ordering bucket starts by their aggregates) is not \
             supported yet — rank the levels below the bucketed property instead",
            grid.source
        )));
    }
    // Same reasoning as the ranked `nullSearchable` rejection, plus a
    // write-path invariant: the insert, delete and update walkers all agree
    // that a null source keeps a single ordinary null entry with its real
    // reference. `nullSearchable: false` would suppress that reference on
    // insert while the set-diff update path maintains it, so the combination
    // is rejected.
    if !index.null_searchable {
        return Err(DataContractError::InvalidContractStructure(format!(
            "a {keyword} index is not supported with nullSearchable: false: documents with a \
             null source keep a single ordinary null entry; leave nullSearchable at its default \
             (true)"
        )));
    }
    if grid.step == 0 {
        return Err(DataContractError::InvalidContractStructure(format!(
            "{keyword}.step must be greater than zero"
        )));
    }
    // The phase is a pure alignment offset: shifting the grid by a whole
    // number of steps reproduces the identical grid, so any value >= step is
    // a second spelling of a smaller phase. One grid, one spelling — reject
    // rather than normalize, so the contract, the transform and the storage
    // key all carry the same number.
    if grid.phase >= grid.step {
        return Err(DataContractError::InvalidContractStructure(format!(
            "{keyword}.phase ({}) must be less than {keyword}.step ({}): the phase only aligns \
             the grid within one step, and a larger value would be a redundant spelling of \
             phase % step",
            grid.phase, grid.step
        )));
    }
    if grid.range == 0 {
        return Err(DataContractError::InvalidContractStructure(format!(
            "{keyword}.range must be greater than zero"
        )));
    }
    if !grid.range.is_multiple_of(grid.step) {
        return Err(DataContractError::InvalidContractStructure(format!(
            "{keyword}.range must be an exact multiple of {keyword}.step so the number of \
             overlapping windows per document is deterministic"
        )));
    }
    match index.index_properties.first() {
        Some(first) if first.name == grid.source => Ok(()),
        Some(first) => Err(DataContractError::InvalidContractStructure(format!(
            "{keyword}.on (\"{}\") must name the first index property (\"{}\"); the windows \
             partition the index by the bucketed property, so it has to be the leading one",
            grid.source, first.name
        ))),
        None => Err(DataContractError::InvalidContractStructure(format!(
            "an index declaring {keyword} must have at least one property"
        ))),
    }
}

impl Index {
    /// Check to see if two objects are conflicting
    pub fn objects_are_conflicting(&self, object1: &ValueMap, object2: &ValueMap) -> bool {
        if !self.unique {
            return false;
        }
        self.properties.iter().all(|property| {
            //if either or both are null then there can not be an overlap
            let Some(value1) = Value::get_optional_from_map(object1, property.name.as_str()) else {
                return false;
            };
            let Some(value2) = Value::get_optional_from_map(object2, property.name.as_str()) else {
                return false;
            };
            match (self.time_range.as_ref(), self.integer_range.as_ref()) {
                (Some(transform), _) if property.name == transform.source => {
                    bucketed_timestamps_conflict(transform, value1, value2)
                }
                (_, Some(transform)) if property.name == transform.source => {
                    bucketed_integers_conflict(transform, value1, value2)
                }
                _ => value1 == value2,
            }
        })
    }

    /// How this index buckets its first property, when it does: the
    /// `timeRange` or `integerRange` grid, owned.
    pub fn bucketing(&self) -> Option<IndexBucketing> {
        match (&self.time_range, &self.integer_range) {
            (Some(transform), _) => Some(IndexBucketing::Time(transform.clone())),
            (None, Some(transform)) => Some(IndexBucketing::Integer(transform.clone())),
            (None, None) => None,
        }
    }

    /// How many windows of the index's `timeRange` or `integerRange` grid
    /// hold one document: 1 for an index without one.
    pub fn windows_per_document(&self) -> u64 {
        self.bucketing()
            .map_or(1, |bucketing| bucketing.overlap_factor().max(1))
    }

    /// Whether this index buckets its first property (`timeRange` or
    /// `integerRange`). A bucketed index stores window starts, not the
    /// property's values, so only a resolved window selection may read it.
    pub fn is_bucketed(&self) -> bool {
        self.time_range.is_some() || self.integer_range.is_some()
    }

    /// Whether this index buckets its first property with exactly `bucketing`:
    /// the same kind, source and grid.
    pub fn is_bucketed_by(&self, bucketing: &IndexBucketing) -> bool {
        match bucketing {
            IndexBucketing::Time(transform) => self.time_range.as_ref() == Some(transform),
            IndexBucketing::Integer(transform) => self.integer_range.as_ref() == Some(transform),
        }
    }

    /// The grid-qualified storage key of the bucketed first property, when
    /// the index buckets it.
    fn bucketed_storage_key(&self, property_name: &str) -> Option<String> {
        match (&self.time_range, &self.integer_range) {
            (Some(transform), _) => Some(transform.storage_key(property_name)),
            (None, Some(transform)) => Some(transform.storage_key(property_name)),
            (None, None) => None,
        }
    }

    /// The first property named a second time, comparing whole paths exactly.
    /// An index has at most ten properties, so the scan needs no allocation.
    pub fn repeated_property(&self) -> Option<&str> {
        for (position, property) in self.properties.iter().enumerate() {
            if self.properties[..position]
                .iter()
                .any(|earlier| earlier.name == property.name)
            {
                return Some(&property.name);
            }
        }
        None
    }

    /// The field names of the index
    pub fn property_names(&self) -> Vec<String> {
        self.properties
            .iter()
            .map(|property| property.name.clone())
            .collect()
    }

    /// The GroveDB index-level key for `property_name` at `position` in this
    /// index's property list. The first property of a time-range or
    /// integer-range index is keyed by the grid's `storage_key` — the name
    /// qualified with the grid, so several grids over one property fork into
    /// sibling subtrees; every other property keeps its bare name.
    ///
    /// Every place that turns this index's properties into GroveDB path
    /// segments — contract setup, the document walkers (via `IndexLevel`,
    /// which stores these same keys), query path derivation, the uniqueness
    /// probe and proof verification — must derive the segment through this
    /// rule, or one logical index splits into two trees.
    pub fn level_key(&self, position: usize, property_name: &str) -> String {
        if position == 0 {
            if let Some(key) = self.bucketed_storage_key(property_name) {
                return key;
            }
        }
        property_name.to_string()
    }

    /// Whether `other`'s first `depth` levels occupy the same GroveDB subtrees
    /// as this index's. Level identity is [`Self::level_key`] — the
    /// grid-qualified storage key for a bucketed first property, the bare name
    /// otherwise — so a bucketed sibling whose declared names match a plain
    /// index's does NOT share its levels. `false` when either index has fewer
    /// than `depth` properties.
    pub fn shares_leading_levels(&self, other: &Index, depth: usize) -> bool {
        self.properties.len() >= depth
            && other.properties.len() >= depth
            && (0..depth).all(|position| {
                self.level_key(position, &self.properties[position].name)
                    == other.level_key(position, &other.properties[position].name)
            })
    }

    /// Name-keyed variant of [`Self::level_key`] for callers that hold a
    /// property name rather than its position: a transform's source is
    /// validated to be the index's first property, so matching the name
    /// against the source identifies the grid-qualified level.
    pub fn level_key_for_property(&self, property_name: &str) -> String {
        let bucketed_source = self
            .time_range
            .as_ref()
            .map(|transform| transform.source.as_str())
            .or(self
                .integer_range
                .as_ref()
                .map(|transform| transform.source.as_str()));
        match bucketed_source {
            Some(source) if source == property_name => self
                .bucketed_storage_key(property_name)
                .unwrap_or_else(|| property_name.to_string()),
            _ => property_name.to_string(),
        }
    }

    /// The terminal's components: one name for a single-property terminal,
    /// several for a composite one (the member key is their encoded values
    /// concatenated in this order), none on a non-indexOnly index.
    pub fn terminal_components(&self) -> &[String] {
        self.terminal.as_deref().unwrap_or(&[])
    }

    /// Whether `name` is one of the terminal's components.
    pub fn terminal_contains(&self, name: &str) -> bool {
        self.terminal_components()
            .iter()
            .any(|component| component == name)
    }

    /// Whether the index involves `name`: as one of its properties or a
    /// component of its terminal.
    pub fn involves(&self, name: &str) -> bool {
        self.terminal_contains(name) || self.properties.iter().any(|property| property.name == name)
    }

    /// Whether the index keeps exactly one entry for every live document,
    /// keyed by values the document carries: it keeps entries (it is no
    /// `summableOffCountIndex` index), skips no document (no `skipIfAbsent`),
    /// drops a deleted document's entry (no `outlivesDelete`), keys none
    /// by `$createdAt`, a timestamp the block assigns, and names no typed
    /// array, whose index enters a document once per element and not at all
    /// for an empty list. An indexOnly type's proof index, a counter's source
    /// index and the index an indexOnly array index's key must hold all need
    /// it. Only indexOnly rules read it, and an indexOnly type names no typed
    /// array before this check admitted one, so the array term changes the
    /// answer for no earlier contract.
    pub fn keys_each_live_document_by_its_values(&self) -> bool {
        !self.is_summable_off_count_index()
            && !self.skip_if_absent
            && !self.outlives_delete
            && !self.involves(property_names::CREATED_AT)
            && self.indexed_array.is_none()
    }

    /// The terminal's single component; `None` on a composite terminal or a
    /// non-indexOnly index.
    pub fn single_terminal(&self) -> Option<&str> {
        match self.terminal.as_deref() {
            Some([component]) => Some(component.as_str()),
            _ => None,
        }
    }

    /// Whether this is a flat index: an indexOnly index with no prefix
    /// properties, whose entries live directly under the level keyed by
    /// [`Self::flat_level_key`].
    pub fn is_flat(&self) -> bool {
        self.properties.is_empty() && self.terminal.is_some()
    }

    /// Whether the index declares any ranking: its last property ranked on
    /// any axis, or an `at` level on any axis. Every level it names is then
    /// an indexed tree.
    pub fn declares_any_ranking(&self) -> bool {
        self.ranks_its_last_property() || self.ranked_at_levels().next().is_some()
    }

    /// The properties the index ranks at through a `{ "at": ... }` form, on
    /// every axis: count, then sum, then average (a property ranked on several
    /// axes repeats).
    pub fn ranked_at_levels(&self) -> impl Iterator<Item = &String> {
        self.ranked_countable_at
            .iter()
            .chain(self.ranked_summable_at.iter())
            .chain(self.ranked_averageable_at.iter())
    }

    /// The positions of the properties `at_levels` names, skipping a name that
    /// is no property of the index (a hand-built `Index` may carry one).
    pub fn at_level_positions<'a>(
        &'a self,
        at_levels: impl IntoIterator<Item = &'a String> + 'a,
    ) -> impl Iterator<Item = usize> + 'a {
        at_levels
            .into_iter()
            .filter_map(|at| self.properties.iter().position(|p| &p.name == at))
    }

    /// Whether the index ranks its last property on any axis, making that
    /// property's tree an indexed tree.
    pub fn ranks_its_last_property(&self) -> bool {
        self.ranked_countable || self.ranked_summable || self.ranked_averageable
    }

    /// Whether this is an index of an indexOnly type: one carrying a terminal,
    /// or a `summableOffCountIndex` index, which keeps counters instead of
    /// entries (only an indexOnly type may declare either).
    pub fn is_index_only(&self) -> bool {
        self.terminal.is_some() || self.is_summable_off_count_index()
    }

    /// Whether this is a `summableOffCountIndex` index: one counter per
    /// group, no entry per document.
    pub fn is_summable_off_count_index(&self) -> bool {
        self.summable_off_count_index.is_some()
    }

    /// Whether this index is `rangeSummable` and ends with `property`. The
    /// tree holding `property`'s values then keeps a signed sum in every node,
    /// so `serialize_value_for_key` 1 keys such a property, when unsigned, as
    /// generation 0 at every protocol version: values of both signs whose
    /// sums fit every node in the earlier key order can leave the signed
    /// 64-bit range in every balanced tree of value order, and a summed
    /// property's type does not tell its stored values are never negative
    /// (an update before protocol version 14 can make a property holding
    /// negative values unsigned).
    pub fn ends_range_summable_with(&self, property: &str) -> bool {
        self.range_summable
            && self
                .properties
                .last()
                .is_some_and(|last| last.name == property)
    }

    /// The position of the shallowest level of this index's count chain: the
    /// shallowest property its count or average ranking names in `at`.
    /// Every value tree from that level down counts its whole subtree. `None`
    /// without a prefix-level count or average ranking.
    pub fn shallowest_count_chain_position(&self) -> Option<usize> {
        self.at_level_positions(
            self.ranked_countable_at
                .iter()
                .chain(self.ranked_averageable_at.iter()),
        )
        .min()
    }

    /// Sum-chain counterpart of [`Self::shallowest_count_chain_position`]:
    /// the shallowest property a sum or average ranking names in `at`, from
    /// which every value tree down sums its whole subtree. Only a
    /// `summableOffCountIndex` index has one.
    pub fn shallowest_sum_chain_position(&self) -> Option<usize> {
        self.at_level_positions(
            self.ranked_summable_at
                .iter()
                .chain(self.ranked_averageable_at.iter()),
        )
        .min()
    }

    /// The name a sum, average or ranking query addresses this index's summed
    /// value by: its `summable` property, or the source index a
    /// `summableOffCountIndex` index sums the entries of (`sum(byPost)`).
    pub fn summed_value_name(&self) -> Option<&str> {
        self.summable
            .as_deref()
            .or(self.summable_off_count_index.as_deref())
    }

    /// The storage key of a flat index's level (see [`flat_level_key_for`]);
    /// `None` unless [`Self::is_flat`].
    pub fn flat_level_key(&self) -> Option<String> {
        self.is_flat()
            .then(|| flat_level_key_for(self.terminal_components()))
    }

    /// Get values
    pub fn extract_values(&self, data: &BTreeMap<String, Value>) -> Vec<Value> {
        self.properties
            .iter()
            .map(|property| data.get(&property.name).cloned().unwrap_or(Value::Null))
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Ord, PartialOrd)]
#[cfg_attr(feature = "serde-conversion", derive(Serialize, Deserialize))]
pub struct IndexProperty {
    pub name: String,
    pub ascending: bool,
}

impl TryFrom<BTreeMap<String, String>> for IndexProperty {
    type Error = ProtocolError;

    fn try_from(value: BTreeMap<String, String>) -> Result<Self, Self::Error> {
        if value.is_empty() {
            return Err(ProtocolError::Error(anyhow!(
                "property in the index definition cannot be empty"
            )));
        }
        if value.len() > 1 {
            return Err(ProtocolError::Error(anyhow!(
                "property in the index cannot contain more than one item: {:#?}",
                value
            )));
        }

        // the unwrap is safe because of the checks above
        let raw_property = value.into_iter().next().unwrap();
        let ascending = match raw_property.1.as_str() {
            "asc" => true,
            "desc" => false,
            sort_order => {
                return Err(ProtocolError::Error(anyhow!(
                    "invalid sorting order: '{}'",
                    sort_order
                )))
            }
        };

        Ok(Self {
            name: raw_property.0,
            ascending,
        })
    }
}

impl Index {
    // The v0 (protocol versions <= 13, frozen on chain) matching rule:
    // every index_name must appear SOMEWHERE in the index's properties
    // (set membership, any order, any position), the order_by fields must
    // be a contiguous in-index-order run (not necessarily at the end),
    // and an in field must be the last or before-last property. The
    // number returned is the number of unused index properties.
    //
    // A case for example if we have an index on person's name and age
    // where we say name == 'Sam' sort by age
    // there is no field operator on age
    // The return value for name == 'Sam' sort by age would be 0
    // The return value for name == 'Sam' and age > 5 sort by age would be 0
    // the return value for sort by age would be 1
    //
    // Because membership is positionless, a query binding only LATER
    // index properties (leaving a leading/middle property unbound) still
    // matches here even though the positional path lowering cannot
    // represent the gap — [`Self::matches_contiguous`] (protocol version
    // 14+) closes that hole. This function must keep its defective
    // semantics byte-for-byte for on-chain replay.
    pub fn matches(
        &self,
        index_names: &[&str],
        in_field_name: Option<&str>,
        order_by: &[&str],
    ) -> Option<u16> {
        Self::matches_over_components(&self.properties, index_names, in_field_name, order_by)
    }

    /// [`Self::matches`] with the index's terminal (an indexOnly index's
    /// member-key property) as a matchable component. The terminal is the
    /// entry level itself — ALWAYS the index's deepest component — so it
    /// never participates in the prefix's order-by reduction: a
    /// constrained terminal leaves prefix ordering intact (each fully
    /// determined path holds at most one entry per member key), a
    /// terminal named in `order_by` must be its LAST (deepest) entry, and
    /// a terminal `in` field trivially satisfies the deepest-position
    /// rule. The prefix properties then match through the exact
    /// [`Self::matches`] algorithm.
    ///
    /// Returns `(difference, terminal_used)` — the difference counts
    /// unused PREFIX properties only (an unused terminal costs nothing),
    /// so scores stay comparable with [`Self::matches`]. On an index
    /// without a terminal this is exactly [`Self::matches`] with
    /// `terminal_used = false`.
    pub fn matches_including_terminal(
        &self,
        index_names: &[&str],
        in_field_name: Option<&str>,
        order_by: &[&str],
    ) -> Option<(u16, bool)> {
        let Some(components) = self.terminal.as_deref() else {
            return self
                .matches(index_names, in_field_name, order_by)
                .map(|difference| (difference, false));
        };
        let is_component = |field: &str| components.iter().any(|component| component == field);

        let terminal_used = index_names.iter().any(|field| is_component(field));
        let prefix_fields: Vec<&str> = index_names
            .iter()
            .copied()
            .filter(|field| !is_component(field))
            .collect();
        let prefix_order_by: &[&str] = match order_by.iter().position(|field| is_component(field)) {
            // Ordering by the terminal (any of its components) is ordering
            // the deepest level — admissible only as the ordering's
            // trailing entries.
            Some(position)
                if order_by[position..].iter().all(|field| is_component(field))
                    && follows_component_order(components, &order_by[position..]) =>
            {
                &order_by[..position]
            }
            Some(_) => return None,
            None => order_by,
        };
        let prefix_in_field = match in_field_name {
            // An `in` on the terminal sits at the deepest position by
            // construction; the prefix keeps no `in` constraint.
            Some(field) if is_component(field) => None,
            other => other,
        };

        let difference = Self::matches_over_components(
            &self.properties,
            &prefix_fields,
            prefix_in_field,
            prefix_order_by,
        )?;
        Some((difference, terminal_used))
    }

    fn matches_over_components(
        properties: &[IndexProperty],
        index_names: &[&str],
        in_field_name: Option<&str>,
        order_by: &[&str],
    ) -> Option<u16> {
        // A FLAT indexOnly index has no prefix components at all: it
        // matches exactly the queries that bind none (its terminal
        // components are matched by the terminal-aware callers, which
        // strip them before reaching here).
        if properties.is_empty() {
            return (index_names.is_empty() && in_field_name.is_none() && order_by.is_empty())
                .then_some(0);
        }
        // Here we are trying to figure out if the Index matches the order by
        // To do so we take the index and go backwards as we need the order by clauses to be
        // continuous, but they do not need to be at the end.
        let mut reduced_properties = properties;
        // let mut should_ignore: Vec<String> = order_by.iter().map(|&str| str.to_string()).collect();
        if !order_by.is_empty() {
            for _ in 0..properties.len() {
                if reduced_properties.len() < order_by.len() {
                    return None;
                }
                let matched_ordering = reduced_properties
                    .iter()
                    .rev()
                    .zip(order_by.iter().rev())
                    .all(|(property, &sort)| property.name.as_str() == sort);
                if matched_ordering {
                    break;
                }
                if let Some((_last, elements)) = reduced_properties.split_last() {
                    // should_ignore.push(last.name.clone());
                    reduced_properties = elements;
                } else {
                    return None;
                }
            }
        }

        let last_property = properties.last()?;

        // the in field can only be on the last or before last property
        if let Some(in_field_name) = in_field_name {
            if last_property.name.as_str() != in_field_name {
                // it can also be on the before last
                if properties.len() == 1 {
                    return None;
                }
                let before_last_property = properties.get(properties.len() - 2)?;
                if before_last_property.name.as_str() != in_field_name {
                    return None;
                }
            }
        }

        let mut d = properties.len();

        for search_name in index_names.iter() {
            if !reduced_properties
                .iter()
                .any(|property| property.name.as_str() == *search_name)
            {
                return None;
            }
            d -= 1;
        }

        Some(d as u16)
    }

    /// [`Self::matches`] with the contiguous-prefix requirement the
    /// positional path lowering depends on (protocol version 14+): the
    /// equality-bound fields must exactly cover the index's leading
    /// properties, a range or `in` clause must sit immediately after them
    /// (in either order when both are present — the lowering nests the
    /// earlier index property outside), and no unused property may precede
    /// a field the query names (so order-by-only fields cannot skip over
    /// an unbound level). Unused TRAILING properties are still permitted
    /// and still count toward the returned difference.
    ///
    /// Fields arrive by role rather than as one flat set because a gapped
    /// shape can be role-invisible: on the index [a, b, c], the query
    /// `a == 1 AND c == 3 AND b > 0` names exactly {a, b, c}, yet its
    /// lowering keys c's equality at b's level and applies b's range at
    /// c's level.
    pub fn matches_contiguous(
        &self,
        equality_fields: &[&str],
        range_field: Option<&str>,
        in_field_name: Option<&str>,
        order_by: &[&str],
    ) -> Option<u16> {
        Self::matches_over_components_contiguous(
            &self.properties,
            equality_fields,
            range_field,
            in_field_name,
            order_by,
        )
    }

    /// [`Self::matches_contiguous`] with the index's terminal (an
    /// indexOnly index's member-key property) as a matchable component,
    /// mirroring [`Self::matches_including_terminal`]: the terminal is
    /// the entry level itself — ALWAYS the index's deepest component — so
    /// it is stripped from every role before the prefix properties match
    /// through the contiguous algorithm. A terminal named in `order_by`
    /// must be its last (deepest) entry; a terminal range or `in`
    /// constraint leaves the prefix without one.
    ///
    /// Returns `(difference, terminal_used)` with the difference counting
    /// unused PREFIX properties only, exactly like the v0 variant.
    pub fn matches_including_terminal_contiguous(
        &self,
        equality_fields: &[&str],
        range_field: Option<&str>,
        in_field_name: Option<&str>,
        order_by: &[&str],
    ) -> Option<(u16, bool)> {
        let Some(components) = self.terminal.as_deref() else {
            return self
                .matches_contiguous(equality_fields, range_field, in_field_name, order_by)
                .map(|difference| (difference, false));
        };
        let is_component = |field: &str| components.iter().any(|component| component == field);

        let terminal_used = equality_fields.iter().any(|field| is_component(field))
            || range_field.is_some_and(is_component)
            || in_field_name.is_some_and(is_component)
            || order_by.iter().any(|field| is_component(field));
        let prefix_equality_fields: Vec<&str> = equality_fields
            .iter()
            .copied()
            .filter(|field| !is_component(field))
            .collect();
        let prefix_range_field = range_field.filter(|field| !is_component(field));
        let prefix_in_field = in_field_name.filter(|field| !is_component(field));
        let prefix_order_by: &[&str] = match order_by.iter().position(|field| is_component(field)) {
            // Ordering by the terminal (any of its components) is ordering
            // the deepest level — admissible only as the ordering's
            // trailing entries.
            Some(position)
                if order_by[position..].iter().all(|field| is_component(field))
                    && follows_component_order(components, &order_by[position..]) =>
            {
                &order_by[..position]
            }
            Some(_) => return None,
            None => order_by,
        };

        let difference = Self::matches_over_components_contiguous(
            &self.properties,
            &prefix_equality_fields,
            prefix_range_field,
            prefix_in_field,
            prefix_order_by,
        )?;
        Some((difference, terminal_used))
    }

    fn matches_over_components_contiguous(
        properties: &[IndexProperty],
        equality_fields: &[&str],
        range_field: Option<&str>,
        in_field_name: Option<&str>,
        order_by: &[&str],
    ) -> Option<u16> {
        // The flat field set the v0 checks (order-by suffix run, in-field
        // placement, membership, difference count) run over — assembled
        // the way `select_best_index` always has, deduplicated.
        let mut index_names: Vec<&str> = equality_fields.to_vec();
        for field in [range_field, in_field_name].into_iter().flatten() {
            if !index_names.contains(&field) {
                index_names.push(field);
            }
        }
        for field in order_by {
            if !index_names.contains(field) {
                index_names.push(field);
            }
        }

        let difference =
            Self::matches_over_components(properties, &index_names, in_field_name, order_by)?;

        // The equality clauses must exactly cover the index's leading
        // properties: the lowering pairs their serialized values with
        // `properties[..equality_fields.len()]` positionally.
        if properties.len() < equality_fields.len() {
            return None;
        }
        if !properties[..equality_fields.len()]
            .iter()
            .all(|property| equality_fields.contains(&property.name.as_str()))
        {
            return None;
        }

        // A range or `in` clause becomes the level right below the
        // equality path, so its field must sit immediately after the
        // equality prefix; with both present they occupy the next two
        // positions (the lowering nests whichever is earlier outside).
        let position_of = |field: &str| {
            properties
                .iter()
                .position(|property| property.name == field)
        };
        let equality_len = equality_fields.len();
        match (range_field, in_field_name) {
            (Some(range_field), Some(in_field)) => {
                let range_position = position_of(range_field)?;
                let in_position = position_of(in_field)?;
                if range_position.min(in_position) != equality_len
                    || range_position.max(in_position) != equality_len + 1
                {
                    return None;
                }
            }
            (Some(field), None) | (None, Some(field)) => {
                if position_of(field)? != equality_len {
                    return None;
                }
            }
            (None, None) => {}
        }

        // No unused property may precede a named one: every field the
        // query names (order-by-only fields included) must fall inside
        // the index prefix of their combined cardinality, leaving unused
        // properties only as a trailing run.
        if properties.len() < index_names.len() {
            return None;
        }
        if !properties[..index_names.len()]
            .iter()
            .all(|property| index_names.contains(&property.name.as_str()))
        {
            return None;
        }

        Some(difference)
    }
}

impl TryFrom<&[(Value, Value)]> for Index {
    type Error = DataContractError;

    /// Parses an index definition **without** the ranked-aggregate grammar.
    ///
    /// This is the pre-meta-schema-v3 (pre protocol version 14) surface: the
    /// three `ranked*` keywords are unknown property names here and are
    /// rejected as such. Call sites that know the contract's
    /// `document_type_schema` version must go through
    /// [`Index::try_from_value_map`] instead so PV14+ contracts can use them.
    fn try_from(index_type_value_map: &[(Value, Value)]) -> Result<Self, Self::Error> {
        Index::try_from_value_map(
            index_type_value_map,
            IndexGrammarAdmissions {
                ranked: false,
                time_range: false,
                integer_range: false,
                terminal: false,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: false,
                no_locking_resolution: false,
            },
        )
    }
}

impl Index {
    /// Parses an index definition from its `(key, value)` map form.
    ///
    /// `ranked_aggregates_allowed` mirrors `document_type_schema >= 3` (i.e.
    /// document meta-schema v3, protocol version 14 and later). When it is
    /// `false` the three ranked keywords (`rankedCountable`, `rankedSummable`,
    /// `rankedAverageable`) are not part of the grammar at all: they fall
    /// through to the unknown-key arm and are rejected with exactly the error a
    /// pre-v14 node produced for them, so a non-validating parse (check_tx,
    /// cache warm-up, restore) cannot smuggle a ranked index past a node whose
    /// protocol version does not know how to lay one out on disk.
    ///
    /// The meta-schema is the other half of this gate — v2 rejects the keys via
    /// `additionalProperties: false` — but it only runs under
    /// `full_validation`, which is why the grammar itself is version-gated too.
    ///
    /// `time_range_allowed` gates the `timeRange` keyword exactly the same
    /// way: it also joined the grammar at meta-schema v3 (protocol version
    /// 14). The flags are separate parameters because they are separate
    /// grammar admissions — a future generation may admit one without the
    /// other.
    ///
    /// `terminal_allowed` gates the `terminal` keyword (indexOnly document
    /// types), which also joined the grammar at meta-schema v3.
    ///
    /// A contested index's `resolution` is converted as [`TryFrom<u8>`] always converted
    /// it. A parse made for a platform version goes through
    /// [`try_from_value_map_for_platform_version`](Self::try_from_value_map_for_platform_version)
    /// instead, which reads it as that version's tables say.
    pub(crate) fn try_from_value_map(
        index_type_value_map: &[(Value, Value)],
        admissions: IndexGrammarAdmissions,
    ) -> Result<Self, DataContractError> {
        Self::parse_value_map(
            index_type_value_map,
            admissions,
            ContestedIndexResolution::try_from,
        )
    }

    /// [`try_from_value_map`](Self::try_from_value_map) for a platform version: a contested
    /// index's `resolution` is read by
    /// [`ContestedIndexResolution::try_from_schema_value`], so by the generation of it the
    /// version's tables select.
    ///
    /// # Errors
    ///
    /// [`ProtocolError::UnknownVersionMismatch`] when the tables select a generation this
    /// build does not have, before anything is parsed; the grammar's own refusals as the
    /// consensus error (or, without validation, the data contract error) every index parse
    /// gives.
    pub(crate) fn try_from_value_map_for_platform_version(
        index_type_value_map: &[(Value, Value)],
        admissions: IndexGrammarAdmissions,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let read_contested_resolution =
            ContestedIndexResolution::schema_value_reader(platform_version)?;
        Self::parse_value_map(index_type_value_map, admissions, read_contested_resolution)
            .map_err(consensus_or_protocol_data_contract_error)
    }

    /// The index grammar, reading a contested index's `resolution` with
    /// `read_contested_resolution`.
    /// The index a typed definition declares, in the grammar `admissions` admits and with a
    /// contested index's `resolution` read as the platform version's tables say: what
    /// [`Self::try_from_value_map_for_platform_version`] makes of the index's schema.
    /// `contested_patterns` says whether the patterns of a contested index are compiled, and
    /// one that does not compile refused, as the index is read ([`ContestedPatterns`]).
    pub(crate) fn try_from_definition_for_platform_version(
        index: &DefinedIndex,
        admissions: IndexGrammarAdmissions,
        contested_patterns: ContestedPatterns,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let read_contested_resolution =
            ContestedIndexResolution::schema_value_reader(platform_version)?;
        let range_countable_implies_countable = admissions.range_countable_implies_countable;
        Self::declared_from_definition(
            index,
            admissions,
            contested_patterns,
            read_contested_resolution,
        )
        .and_then(|declared| Self::from_declared(declared, range_countable_implies_countable))
        .map_err(consensus_or_protocol_data_contract_error)
    }

    /// The keywords of an index a typed definition declares, read in the order the definition
    /// holds them, which is the order of the keys of the schema it writes back: each keyword
    /// as [`Self::parse_value_map`] reads it off that schema, held to the rules that reader
    /// holds a keyword to on its own. A keyword the grammar does not admit is refused as an
    /// unexpected one, as there.
    #[cfg_attr(not(feature = "validation"), allow(unused_variables))]
    fn declared_from_definition(
        index: &DefinedIndex,
        admissions: IndexGrammarAdmissions,
        contested_patterns: ContestedPatterns,
        read_contested_resolution: ContestedResolutionReader,
    ) -> Result<DeclaredIndex, DataContractError> {
        let IndexGrammarAdmissions {
            ranked: ranked_aggregates_allowed,
            time_range: time_range_allowed,
            integer_range: integer_range_allowed,
            terminal: terminal_allowed,
            preallocated: preallocated_allowed,
            outlives_delete: outlives_delete_allowed,
            skip_if_absent: skip_if_absent_allowed,
            summable_off_count_index: summable_off_count_index_allowed,
            range_countable_implies_countable: _,
            no_locking_resolution: no_locking_resolution_allowed,
        } = admissions;
        let admitted = |allowed: bool| {
            if allowed {
                Ok(())
            } else {
                Err(DataContractError::ValueWrongType(
                    "unexpected property name".to_string(),
                ))
            }
        };
        let aggregated = |keyword: &str, property: &str| {
            if property.is_empty() {
                Err(DataContractError::ValueWrongType(format!(
                    "{keyword} value must be a non-empty string naming an integer property, or \
                     null"
                )))
            } else {
                Ok(Some(property.to_string()))
            }
        };
        let ranking = |keyword: &str, ranked: &DefinedRanked| match ranked {
            DefinedRanked::Flag(flag) => Ok(Ranking::Flag(*flag)),
            DefinedRanked::At(at) => {
                checked_ranked_at_levels(keyword, at.at.as_slice().to_vec()).map(Ranking::At)
            }
        };

        let mut declared = DeclaredIndex {
            unique: false,
            null_searchable: true,
            name: Some(index.name.clone()),
            contested_index: None,
            index_properties: Vec::new(),
            countable: IndexCountability::NotCountable,
            countable_was_explicit: false,
            range_countable: false,
            range_countable_was_explicit: false,
            summable: None,
            range_summable: false,
            range_summable_was_explicit: false,
            averageable: None,
            range_averageable: false,
            ranked_countable: Ranking::Flag(false),
            ranked_summable: Ranking::Flag(false),
            ranked_averageable: Ranking::Flag(false),
            time_range: None,
            integer_range: None,
            terminal: None,
            preallocated: false,
            outlives_delete: false,
            skip_if_absent: false,
            skip_if_absent_properties: Vec::new(),
            summable_off_count_index: None,
        };

        if let Some(properties) = &index.properties {
            declared.index_properties = properties
                .iter()
                .map(|property| IndexProperty {
                    name: property.name.clone(),
                    ascending: match property.value {
                        DefinedSortOrder::Asc => true,
                    },
                })
                .collect();
        }
        if let Some(unique) = index.unique {
            declared.unique = unique;
        }
        if let Some(null_searchable) = index.null_searchable {
            declared.null_searchable = null_searchable;
        }
        if let Some(contested) = &index.contested {
            let mut contested_index_information = ContestedIndexInformation {
                resolution: read_contested_resolution(contested.resolution.code())
                    .map_err(|e: ProtocolError| DataContractError::ValueWrongType(e.to_string()))?,
                ..Default::default()
            };
            if contested_index_information.resolution
                == ContestedIndexResolution::MasternodeVoteNoLocking
                && !no_locking_resolution_allowed
            {
                return Err(no_locking_resolution_not_admitted());
            }
            for field_match in contested.field_matches.iter().flatten() {
                // A build of bytes nothing has authenticated compiles no pattern they name
                #[cfg(feature = "validation")]
                if contested_patterns == ContestedPatterns::CompiledOnBuild {
                    Regex::new(&field_match.regex_pattern)
                        .map_err(|e| RegexError(format!("invalid field match regex: {}", e)))?;
                }
                contested_index_information.field_matches.insert(
                    field_match.field.clone(),
                    ContestedIndexFieldMatch::Regex(LazyRegex::new(
                        field_match.regex_pattern.clone(),
                    )),
                );
            }
            declared.contested_index = Some(contested_index_information);
        }
        if let Some(countable) = &index.countable {
            declared.countable_was_explicit = true;
            declared.countable = match countable {
                DefinedCountable::Flag(true) => IndexCountability::Countable,
                DefinedCountable::Flag(false) => IndexCountability::NotCountable,
                DefinedCountable::Mode(DefinedCountableMode::NotCountable) => {
                    IndexCountability::NotCountable
                }
                DefinedCountable::Mode(DefinedCountableMode::Countable) => {
                    IndexCountability::Countable
                }
                DefinedCountable::Mode(DefinedCountableMode::CountableAllowingOffset) => {
                    IndexCountability::CountableAllowingOffset
                }
            };
        }
        if let Some(range_countable) = index.range_countable {
            declared.range_countable_was_explicit = true;
            declared.range_countable = range_countable;
        }
        if let Some(summable) = &index.summable {
            declared.summable = aggregated("summable", summable)?;
        }
        if let Some(range_summable) = index.range_summable {
            declared.range_summable_was_explicit = true;
            declared.range_summable = range_summable;
        }
        if let Some(averageable) = &index.averageable {
            declared.averageable = aggregated("averageable", averageable)?;
        }
        if let Some(range_averageable) = index.range_averageable {
            declared.range_averageable = range_averageable;
        }
        if let Some(ranked) = &index.ranked_countable {
            admitted(ranked_aggregates_allowed)?;
            declared.ranked_countable = ranking(RANKED_COUNTABLE, ranked)?;
        }
        if let Some(ranked) = &index.ranked_summable {
            admitted(ranked_aggregates_allowed)?;
            declared.ranked_summable = ranking(RANKED_SUMMABLE, ranked)?;
        }
        if let Some(ranked) = &index.ranked_averageable {
            admitted(ranked_aggregates_allowed)?;
            declared.ranked_averageable = ranking(RANKED_AVERAGEABLE, ranked)?;
        }
        if let Some(time_range) = &index.time_range {
            admitted(time_range_allowed)?;
            declared.time_range = Some(TimeRangeTransform {
                source: time_range.on.clone(),
                range_seconds: time_range.range,
                step_seconds: time_range.step,
                phase_seconds: time_range.phase.unwrap_or(0),
                ttl_seconds: time_range.ttl,
            });
        }
        if let Some(integer_range) = &index.integer_range {
            admitted(integer_range_allowed)?;
            declared.integer_range = Some(IntegerRangeTransform {
                source: integer_range.on.clone(),
                range: integer_range.range,
                step: integer_range.step,
                phase: integer_range.phase.unwrap_or(0),
                key_type: IntegerRangeKeyType::default(),
            });
        }
        if let Some(terminal) = &index.terminal {
            admitted(terminal_allowed)?;
            declared.terminal = Some(checked_terminal(terminal.as_slice().to_vec())?);
        }
        if let Some(preallocated) = index.preallocated {
            admitted(preallocated_allowed)?;
            declared.preallocated = preallocated;
        }
        if let Some(outlives_delete) = index.outlives_delete {
            admitted(outlives_delete_allowed)?;
            declared.outlives_delete = outlives_delete;
        }
        match &index.skip_if_absent {
            None => {}
            Some(skip_if_absent) => {
                admitted(skip_if_absent_allowed)?;
                match skip_if_absent {
                    DefinedSkipIfAbsent::Flag(flag) => {
                        declared.skip_if_absent = *flag;
                    }
                    DefinedSkipIfAbsent::Properties(names) => {
                        if names.is_empty() {
                            return Err(DataContractError::InvalidContractStructure(
                                "skipIfAbsent must name at least one property, or be a boolean"
                                    .to_string(),
                            ));
                        }
                        declared.skip_if_absent = true;
                        declared.skip_if_absent_properties = names.clone();
                    }
                }
            }
        }
        if let Some(source) = &index.summable_off_count_index {
            admitted(summable_off_count_index_allowed)?;
            if source.is_empty() {
                return Err(DataContractError::InvalidContractStructure(
                    "summableOffCountIndex must name an index; an empty string names nothing"
                        .to_string(),
                ));
            }
            declared.summable_off_count_index = Some(source.clone());
        }
        Ok(declared)
    }

    fn parse_value_map(
        index_type_value_map: &[(Value, Value)],
        admissions: IndexGrammarAdmissions,
        read_contested_resolution: ContestedResolutionReader,
    ) -> Result<Self, DataContractError> {
        let IndexGrammarAdmissions {
            ranked: ranked_aggregates_allowed,
            time_range: time_range_allowed,
            integer_range: integer_range_allowed,
            terminal: terminal_allowed,
            preallocated: preallocated_allowed,
            outlives_delete: outlives_delete_allowed,
            skip_if_absent: skip_if_absent_allowed,
            summable_off_count_index: summable_off_count_index_allowed,
            range_countable_implies_countable,
            no_locking_resolution: no_locking_resolution_allowed,
        } = admissions;
        // Decouple the map
        // It contains properties and a unique key
        // If the unique key is absent, then unique is false
        // If present, then use that value
        // For properties, we iterate each and move it to IndexProperty

        let mut unique = false;
        // The default for null searchable should be true. Do not change this without very
        // careful thought and consideration.
        let mut null_searchable = true;
        let mut name = None;
        let mut contested_index = None;
        let mut index_properties: Vec<IndexProperty> = Vec::new();
        let mut countable = IndexCountability::NotCountable;
        // Tracks whether `countable` was explicitly present in the
        // input map (regardless of value). After the loop, the default
        // `NotCountable` is indistinguishable from an explicit
        // `countable: "notCountable"` on the parsed enum — we need
        // this bit to know whether `averageable` may silently promote
        // (omitted countable: yes) or must reject (explicit
        // `notCountable`: contradiction with averageable's implied
        // countability).
        let mut countable_was_explicit = false;
        let mut range_countable = false;
        // Same explicit-vs-default tracking for `rangeCountable` and
        // `rangeSummable`. After the loop the default `false` is
        // indistinguishable from an explicit `rangeCountable: false`
        // on the parsed bool — but the two have different conflict
        // semantics under `rangeAverageable: true`: omitted is
        // silently promotable; explicit `false` is a contradiction
        // we surface to the author.
        let mut range_countable_was_explicit = false;
        let mut summable: Option<String> = None;
        let mut range_summable = false;
        let mut range_summable_was_explicit = false;
        // `averageable` / `rangeAverageable` are syntactic sugar for the
        // count+sum combination — same on-disk layout and same query
        // surface, just a friendlier name for authors who think in terms
        // of averages rather than (count, sum) pairs. Parsed into the
        // existing flags below after the value-key loop; intermediate
        // bindings here let us detect conflicts (e.g. `averageable: "x"`
        // alongside `summable: "y"`) before the merge.
        let mut averageable: Option<String> = None;
        let mut range_averageable = false;
        // Ranking axes (meta-schema v3 / PV14+). Each one is an independent
        // opt-in that adds one ordered secondary tree to the terminal
        // property-name tree; unlike `averageable` / `rangeAverageable` there
        // is no sugar relationship between them, so no explicit-vs-default
        // tracking is needed — nothing ever promotes them.
        // Each ranking's object form `{ "at": … }` — one property name or an
        // array of them — is held raw until after the loop, because resolving
        // each (does it name an index property? is it the last one, i.e. the
        // terminal form spelled longhand?) needs the parsed property list.
        let mut ranked_countable = Ranking::Flag(false);
        let mut ranked_summable = Ranking::Flag(false);
        let mut ranked_averageable = Ranking::Flag(false);
        let mut time_range: Option<TimeRangeTransform> = None;
        let mut integer_range: Option<IntegerRangeTransform> = None;
        let mut terminal: Option<Vec<String>> = None;
        let mut preallocated = false;
        let mut outlives_delete = false;
        let mut skip_if_absent = false;
        // The array form of `skipIfAbsent`, held raw until after the loop:
        // checking that each name is one of the index's properties, and
        // sorting the set into index order, needs the parsed property list.
        let mut skip_if_absent_properties: Vec<String> = Vec::new();
        let mut summable_off_count_index: Option<String> = None;

        for (key_value, value_value) in index_type_value_map {
            let key = key_value.to_str()?;

            match key {
                "name" => {
                    name = Some(
                        value_value
                            .as_text()
                            .ok_or(DataContractError::InvalidContractStructure(
                                "index name should be a string".to_string(),
                            ))?
                            .to_owned(),
                    );
                }
                "unique" => {
                    if value_value.is_bool() {
                        unique = value_value.as_bool().expect("confirmed as bool");
                    }
                }
                "nullSearchable" => {
                    if value_value.is_bool() {
                        null_searchable = value_value.as_bool().expect("confirmed as bool");
                    }
                }
                "contested" => {
                    let contested_properties_value_map = value_value.to_map()?;

                    let mut contested_index_information = ContestedIndexInformation::default();

                    for (contested_key_value, contested_value) in contested_properties_value_map {
                        let contested_key = contested_key_value
                            .to_str()
                            .map_err(|e| DataContractError::ValueDecodingError(e.to_string()))?;
                        match contested_key {
                            "fieldMatches" => {
                                let field_matches_array = contested_value.to_array_ref()?;
                                for field_match in field_matches_array {
                                    let field_match_map = field_match.to_map()?;
                                    let mut name = None;
                                    let mut field_matches = None;
                                    for (field_match_key_as_value, field_match_value) in
                                        field_match_map
                                    {
                                        let field_match_key =
                                            field_match_key_as_value.to_str().map_err(|e| {
                                                DataContractError::ValueDecodingError(e.to_string())
                                            })?;
                                        match field_match_key {
                                            "field" => {
                                                let field = field_match_value.to_str()?.to_owned();
                                                name = Some(field);
                                            }
                                            "regexPattern" => {
                                                let regex_str =
                                                    field_match_value.to_str()?.to_owned();

                                                #[cfg(feature = "validation")]
                                                Regex::new(&regex_str).map_err(|e| {
                                                    RegexError(format!(
                                                        "invalid field match regex: {}",
                                                        e
                                                    ))
                                                })?;

                                                field_matches =
                                                    Some(ContestedIndexFieldMatch::Regex(
                                                        LazyRegex::new(regex_str),
                                                    ));
                                            }
                                            key => {
                                                return Err(DataContractError::ValueWrongType(
                                                    format!("unexpected field match key {}", key),
                                                ));
                                            }
                                        }
                                    }
                                    if name.is_none() {
                                        return Err(DataContractError::FieldRequirementUnmet(
                                            format!(
                                                "field not present in contested fieldMatches {}",
                                                key
                                            ),
                                        ));
                                    }
                                    if field_matches.is_none() {
                                        return Err(DataContractError::FieldRequirementUnmet(
                                            format!(
                                                "field not present in contested fieldMatches {}",
                                                key
                                            ),
                                        ));
                                    }
                                    contested_index_information
                                        .field_matches
                                        .insert(name.unwrap(), field_matches.unwrap());
                                }
                            }
                            "resolution" => {
                                let resolution_int = contested_value.to_integer::<u8>()?;
                                contested_index_information.resolution = read_contested_resolution(
                                    resolution_int,
                                )
                                .map_err(|e: ProtocolError| {
                                    DataContractError::ValueWrongType(e.to_string())
                                })?;
                                if contested_index_information.resolution
                                    == ContestedIndexResolution::MasternodeVoteNoLocking
                                    && !no_locking_resolution_allowed
                                {
                                    return Err(no_locking_resolution_not_admitted());
                                }
                            }
                            "description" => {}
                            key => {
                                return Err(DataContractError::ValueWrongType(format!(
                                    "unexpected contested key {}",
                                    key
                                )));
                            }
                        }
                    }
                    contested_index = Some(contested_index_information);
                }
                "countable" => {
                    // Accept either:
                    //   - boolean: `true` → Countable, `false` → NotCountable.
                    //     This preserves v0 contracts (whose meta-schema enforces
                    //     `"type": "boolean"`) and any v1 contracts written before
                    //     the enum form was introduced.
                    //   - string: one of `"notCountable"`, `"countable"`,
                    //     `"countableAllowingOffset"` (camelCase, matching the
                    //     `IndexCountability` serde rename rule).
                    countable_was_explicit = true;
                    countable = match value_value {
                        Value::Bool(true) => IndexCountability::Countable,
                        Value::Bool(false) => IndexCountability::NotCountable,
                        Value::Text(s) => match s.as_str() {
                            "notCountable" => IndexCountability::NotCountable,
                            "countable" => IndexCountability::Countable,
                            "countableAllowingOffset" => IndexCountability::CountableAllowingOffset,
                            other => {
                                return Err(DataContractError::ValueWrongType(format!(
                                    "countable value must be a boolean or one of \
                                     \"notCountable\" / \"countable\" / \
                                     \"countableAllowingOffset\"; got {:?}",
                                    other
                                )))
                            }
                        },
                        _ => {
                            return Err(DataContractError::ValueWrongType(
                                "countable value must be a boolean or a string".to_string(),
                            ))
                        }
                    };
                }
                "rangeCountable" => {
                    range_countable_was_explicit = true;
                    range_countable =
                        value_value
                            .as_bool()
                            .ok_or(DataContractError::ValueWrongType(
                                "rangeCountable value must be a boolean".to_string(),
                            ))?;
                }
                "summable" => {
                    // `summable` names the integer property whose value-per-
                    // document contributes to the index's running sum. Two
                    // accepted shapes:
                    //   - `null` → not summable (same as omitting the key).
                    //   - string → property name (must exist on the doctype,
                    //     be `type: integer`, and appear in `required`;
                    //     enforced by higher-level doctype validation).
                    summable = match value_value {
                        Value::Null => None,
                        Value::Text(s) if !s.is_empty() => Some(s.clone()),
                        Value::Text(_) => {
                            return Err(DataContractError::ValueWrongType(
                                "summable value must be a non-empty string naming an integer \
                                 property, or null"
                                    .to_string(),
                            ))
                        }
                        _ => {
                            return Err(DataContractError::ValueWrongType(
                                "summable value must be a string naming an integer property, \
                                 or null"
                                    .to_string(),
                            ))
                        }
                    };
                }
                "rangeSummable" => {
                    range_summable_was_explicit = true;
                    range_summable =
                        value_value
                            .as_bool()
                            .ok_or(DataContractError::ValueWrongType(
                                "rangeSummable value must be a boolean".to_string(),
                            ))?;
                }
                "averageable" => {
                    // `averageable: "<prop>"` is shorthand for
                    // `countable: "countable"` + `summable: "<prop>"`.
                    // Same parsing rules as `summable`: null = not
                    // averageable, non-empty string = property name.
                    averageable =
                        match value_value {
                            Value::Null => None,
                            Value::Text(s) if !s.is_empty() => Some(s.clone()),
                            Value::Text(_) => return Err(DataContractError::ValueWrongType(
                                "averageable value must be a non-empty string naming an integer \
                                 property, or null"
                                    .to_string(),
                            )),
                            _ => return Err(DataContractError::ValueWrongType(
                                "averageable value must be a string naming an integer property, \
                                 or null"
                                    .to_string(),
                            )),
                        };
                }
                "rangeAverageable" => {
                    // `rangeAverageable: true` is shorthand for
                    // `rangeCountable: true` + `rangeSummable: true`.
                    range_averageable =
                        value_value
                            .as_bool()
                            .ok_or(DataContractError::ValueWrongType(
                                "rangeAverageable value must be a boolean".to_string(),
                            ))?;
                }
                // The three ranking keywords are guarded on
                // `ranked_aggregates_allowed`: when the contract's
                // `document_type_schema` version predates v3 the guard fails,
                // the arm doesn't match, and the key falls through to the
                // unknown-property arm below — byte-identical to how a node
                // without this feature rejects it.
                RANKED_COUNTABLE if ranked_aggregates_allowed => {
                    // Two spellings: the boolean form ranks the terminal
                    // level's groups by direct member count; the object form
                    // `{ "at": … }` names the level(s) the Count axis
                    // aggregates at — one property name or an array of them.
                    // A non-terminal name ranks that property's values by
                    // whole-subtree count; naming the last property is the
                    // terminal form spelled longhand, so an array carrying
                    // both (e.g. `["hashtag", "postId"]` on
                    // `[hashtag, postId]`) declares BOTH rankings on one
                    // index — the nested-secondaries shape the storage layer
                    // maintains as one count-propagation chain.
                    //
                    // A repeated key keeps its last spelling (see `Ranking`).
                    ranked_countable = Ranking::parse(RANKED_COUNTABLE, value_value)?;
                }
                // The Sum and Avg axes take the same two spellings as the
                // Count axis. The object form is only admitted on a
                // `summableOffCountIndex` index (checked once the whole map
                // is read), whose counters carry the sums its chain ranks by.
                RANKED_SUMMABLE if ranked_aggregates_allowed => {
                    ranked_summable = Ranking::parse(RANKED_SUMMABLE, value_value)?;
                }
                RANKED_AVERAGEABLE if ranked_aggregates_allowed => {
                    ranked_averageable = Ranking::parse(RANKED_AVERAGEABLE, value_value)?;
                }
                // `timeRange` is guarded the same way as the ranking keywords
                // above: it joined the grammar at meta-schema v3, so below
                // that the key falls through to the unknown-property arm.
                TIME_RANGE if time_range_allowed => {
                    let time_range_map =
                        value_value
                            .as_map()
                            .ok_or(DataContractError::ValueWrongType(
                                "timeRange value should be a map".to_string(),
                            ))?;

                    let mut source: Option<String> = None;
                    let mut range_seconds: Option<u64> = None;
                    let mut step_seconds: Option<u64> = None;
                    let mut phase_seconds: u64 = 0;
                    let mut ttl_seconds: Option<u64> = None;

                    for (tr_key_value, tr_value) in time_range_map {
                        let tr_key = tr_key_value
                            .to_str()
                            .map_err(|e| DataContractError::ValueDecodingError(e.to_string()))?;
                        match tr_key {
                            "on" => {
                                source = Some(
                                    tr_value
                                        .as_text()
                                        .ok_or(DataContractError::ValueWrongType(
                                            "timeRange.on should be a string".to_string(),
                                        ))?
                                        .to_owned(),
                                );
                            }
                            "range" => {
                                range_seconds = Some(tr_value.to_integer().map_err(|_| {
                                    DataContractError::ValueWrongType(
                                        "timeRange.range should be an integer".to_string(),
                                    )
                                })?);
                            }
                            "step" => {
                                step_seconds = Some(tr_value.to_integer().map_err(|_| {
                                    DataContractError::ValueWrongType(
                                        "timeRange.step should be an integer".to_string(),
                                    )
                                })?);
                            }
                            "phase" => {
                                phase_seconds = tr_value.to_integer().map_err(|_| {
                                    DataContractError::ValueWrongType(
                                        "timeRange.phase should be an integer".to_string(),
                                    )
                                })?;
                            }
                            "ttl" => {
                                ttl_seconds = Some(tr_value.to_integer().map_err(|_| {
                                    DataContractError::ValueWrongType(
                                        "timeRange.ttl should be an integer".to_string(),
                                    )
                                })?);
                            }
                            other => {
                                return Err(DataContractError::InvalidContractStructure(format!(
                                    "unexpected timeRange field: {}",
                                    other
                                )));
                            }
                        }
                    }

                    let source = source.ok_or(DataContractError::InvalidContractStructure(
                        "timeRange requires an `on` field naming the source timestamp property"
                            .to_string(),
                    ))?;
                    let range_seconds =
                        range_seconds.ok_or(DataContractError::InvalidContractStructure(
                            "timeRange requires a `range` field (range length in seconds)"
                                .to_string(),
                        ))?;
                    let step_seconds =
                        step_seconds.ok_or(DataContractError::InvalidContractStructure(
                            "timeRange requires a `step` field (interval between range starts in \
                             seconds)"
                                .to_string(),
                        ))?;

                    time_range = Some(TimeRangeTransform {
                        source,
                        range_seconds,
                        step_seconds,
                        phase_seconds,
                        ttl_seconds,
                    });
                }
                // `integerRange` joined the grammar with `timeRange`, at
                // meta-schema v3; below that the key falls through to the
                // unknown-property arm.
                INTEGER_RANGE if integer_range_allowed => {
                    let integer_range_map =
                        value_value
                            .as_map()
                            .ok_or(DataContractError::ValueWrongType(
                                "integerRange value should be a map".to_string(),
                            ))?;

                    let mut source: Option<String> = None;
                    let mut range: Option<u64> = None;
                    let mut step: Option<u64> = None;
                    let mut phase: u64 = 0;

                    for (ir_key_value, ir_value) in integer_range_map {
                        let ir_key = ir_key_value
                            .to_str()
                            .map_err(|e| DataContractError::ValueDecodingError(e.to_string()))?;
                        let integer = |name: &str| {
                            ir_value.to_integer::<u64>().map_err(|_| {
                                DataContractError::ValueWrongType(format!(
                                    "integerRange.{} should be a non-negative integer",
                                    name
                                ))
                            })
                        };
                        match ir_key {
                            "on" => {
                                source = Some(
                                    ir_value
                                        .as_text()
                                        .ok_or(DataContractError::ValueWrongType(
                                            "integerRange.on should be a string".to_string(),
                                        ))?
                                        .to_owned(),
                                );
                            }
                            "range" => range = Some(integer("range")?),
                            "step" => step = Some(integer("step")?),
                            "phase" => phase = integer("phase")?,
                            other => {
                                return Err(DataContractError::InvalidContractStructure(format!(
                                    "unexpected integerRange field: {}",
                                    other
                                )));
                            }
                        }
                    }

                    let source = source.ok_or(DataContractError::InvalidContractStructure(
                        "integerRange requires an `on` field naming the integer property to \
                         bucket"
                            .to_string(),
                    ))?;
                    let range = range.ok_or(DataContractError::InvalidContractStructure(
                        "integerRange requires a `range` field (window length)".to_string(),
                    ))?;
                    let step = step.ok_or(DataContractError::InvalidContractStructure(
                        "integerRange requires a `step` field (interval between window starts)"
                            .to_string(),
                    ))?;

                    // The key type is resolved from the document schema by
                    // the document-type parser; see
                    // `IntegerRangeTransform::key_type`.
                    integer_range = Some(IntegerRangeTransform {
                        source,
                        range,
                        step,
                        phase,
                        key_type: IntegerRangeKeyType::default(),
                    });
                }
                // `terminal` is guarded the same way as the ranking keywords
                // above: it joined the grammar at meta-schema v3, so below
                // that the key falls through to the unknown-property arm.
                // Whether the declaring document type is actually indexOnly —
                // the only place the keyword is legal — is a doc-type-level
                // fact this parser cannot see; `apply_index_only` in
                // `try_from_schema::common` enforces it.
                TERMINAL if terminal_allowed => {
                    // A bare name is a single-component terminal; an array
                    // is a composite one, keyed by the concatenation of its
                    // components' encoded values in the listed order.
                    let components: Vec<String> = match value_value {
                        Value::Text(terminal_name) => vec![terminal_name.clone()],
                        Value::Array(entries) => entries
                            .iter()
                            .map(|entry| {
                                entry.as_text().map(str::to_owned).ok_or(
                                    DataContractError::ValueWrongType(
                                        "every terminal component must be a string naming a \
                                         property"
                                            .to_string(),
                                    ),
                                )
                            })
                            .collect::<Result<_, _>>()?,
                        _ => {
                            return Err(DataContractError::ValueWrongType(
                                "terminal value must be a property name or an array of \
                                 property names"
                                    .to_string(),
                            ))
                        }
                    };
                    let components = checked_terminal(components)?;
                    terminal = Some(components);
                }
                // `preallocated` is guarded the same way as `terminal` above:
                // it joined the grammar at meta-schema v3, so below that the
                // key falls through to the unknown-property arm. Whether the
                // declaring document type is indexOnly and the index path is
                // actually determined by a refersTo declaration are doc-type
                // facts this parser cannot see; `apply_index_only` in
                // `try_from_schema::common` enforces both.
                PREALLOCATED if preallocated_allowed => {
                    preallocated =
                        value_value
                            .as_bool()
                            .ok_or(DataContractError::ValueWrongType(
                                "preallocated value must be a boolean".to_string(),
                            ))?;
                }
                // `outlivesDelete` is guarded like `preallocated`: it joined
                // the grammar at meta-schema v3. Whether the declaring type is
                // indexOnly, and the index a `timeRange` one with a `ttl`, are
                // checked by `apply_index_only` in `try_from_schema::common`.
                OUTLIVES_DELETE if outlives_delete_allowed => {
                    outlives_delete =
                        value_value
                            .as_bool()
                            .ok_or(DataContractError::ValueWrongType(
                                "outlivesDelete value must be a boolean".to_string(),
                            ))?;
                }
                // `skipIfAbsent` is guarded the same way as `terminal` and
                // `preallocated` above: it joined the grammar at meta-schema
                // v3, so below that the key falls through to the
                // unknown-property arm. Whether each skip property is
                // optional, top-level and not a system property are doc-type
                // facts this parser cannot see; `apply_index_only` in
                // `try_from_schema::common` enforces them, and
                // `parse_indices` resolves the `true` spelling.
                SKIP_IF_ABSENT if skip_if_absent_allowed => match value_value {
                    Value::Bool(flag) => {
                        // A repeated key keeps its last value, as the
                        // meta-schema's JSON view does: the flag and the set
                        // are replaced together, so they can never disagree.
                        skip_if_absent = *flag;
                        skip_if_absent_properties.clear();
                    }
                    Value::Array(names) => {
                        if names.is_empty() {
                            return Err(DataContractError::InvalidContractStructure(
                                "skipIfAbsent must name at least one property, or be a boolean"
                                    .to_string(),
                            ));
                        }
                        skip_if_absent = true;
                        skip_if_absent_properties = names
                            .iter()
                            .map(|name| {
                                name.as_text().map(str::to_string).ok_or(
                                    DataContractError::ValueWrongType(
                                        "skipIfAbsent array items must be property names"
                                            .to_string(),
                                    ),
                                )
                            })
                            .collect::<Result<_, _>>()?;
                    }
                    _ => {
                        return Err(DataContractError::ValueWrongType(
                            "skipIfAbsent value must be a boolean or an array of property names"
                                .to_string(),
                        ));
                    }
                },
                // `summableOffCountIndex` is guarded like `terminal`: it joined the grammar
                // at meta-schema v3. The rules that need the other indexes of
                // the type (the source exists and holds every document once,
                // its properties are this index's, the rest are fixed by its
                // references) are checked by `apply_index_only`, and the
                // immutability of the referenced values by the contract-level
                // validation.
                SUMMABLE_OFF_COUNT_INDEX if summable_off_count_index_allowed => {
                    let source = value_value
                        .as_text()
                        .ok_or(DataContractError::ValueWrongType(
                            "summableOffCountIndex value must be the name of an index".to_string(),
                        ))?;
                    if source.is_empty() {
                        return Err(DataContractError::InvalidContractStructure(
                            "summableOffCountIndex must name an index; an empty string names nothing"
                                .to_string(),
                        ));
                    }
                    summable_off_count_index = Some(source.to_string());
                }
                "properties" => {
                    let properties =
                        value_value
                            .as_array()
                            .ok_or(DataContractError::ValueWrongType(
                                "properties value should be an array".to_string(),
                            ))?;

                    // Iterate over this and get the index properties
                    for property in properties {
                        let property_map =
                            property.as_map().ok_or(DataContractError::ValueWrongType(
                                "each property of an index should be a map".to_string(),
                            ))?;

                        let index_property = IndexProperty::from_platform_value(property_map)?;
                        index_properties.push(index_property);
                    }
                }
                _ => {
                    return Err(DataContractError::ValueWrongType(
                        "unexpected property name".to_string(),
                    ))
                }
            }
        }

        Self::from_declared(
            DeclaredIndex {
                unique,
                null_searchable,
                name,
                contested_index,
                index_properties,
                countable,
                countable_was_explicit,
                range_countable,
                range_countable_was_explicit,
                summable,
                range_summable,
                range_summable_was_explicit,
                averageable,
                range_averageable,
                ranked_countable,
                ranked_summable,
                ranked_averageable,
                time_range,
                integer_range,
                terminal,
                preallocated,
                outlives_delete,
                skip_if_absent,
                skip_if_absent_properties,
                summable_off_count_index,
            },
            range_countable_implies_countable,
        )
    }

    /// The index a document type declares, from its keywords as they were read
    /// ([`DeclaredIndex`]): the rules on which of them go together, and the desugaring of the
    /// shorthands among them. Reads nothing more of the declaration.
    fn from_declared(
        declared: DeclaredIndex,
        range_countable_implies_countable: bool,
    ) -> Result<Self, DataContractError> {
        let DeclaredIndex {
            unique,
            null_searchable,
            name,
            contested_index,
            index_properties,
            mut countable,
            countable_was_explicit,
            mut range_countable,
            range_countable_was_explicit,
            mut summable,
            mut range_summable,
            range_summable_was_explicit,
            averageable,
            range_averageable,
            ranked_countable,
            ranked_summable,
            ranked_averageable,
            time_range,
            integer_range,
            terminal,
            preallocated,
            outlives_delete,
            skip_if_absent,
            mut skip_if_absent_properties,
            summable_off_count_index,
        } = declared;

        if contested_index.is_some() && !unique {
            return Err(DataContractError::InvalidContractStructure(
                "contest supported only for unique indexes".to_string(),
            ));
        }

        // Resolve the array form of `skipIfAbsent` against the property list:
        // every name is one of the index's own properties (a terminal
        // component is a member key and can never be absent), named once, and
        // the set is sorted into index-property order so every spelling of one
        // set parses identically.
        if !skip_if_absent_properties.is_empty() {
            for (position, skip_property) in skip_if_absent_properties.iter().enumerate() {
                if skip_if_absent_properties[..position].contains(skip_property) {
                    return Err(DataContractError::InvalidContractStructure(format!(
                        "skipIfAbsent names \"{}\" twice",
                        skip_property
                    )));
                }
            }
            let mut skip_positions: Vec<(usize, String)> = Vec::new();
            for skip_property in skip_if_absent_properties.drain(..) {
                let Some(position) = index_properties
                    .iter()
                    .position(|property| property.name == skip_property)
                else {
                    return Err(DataContractError::InvalidContractStructure(format!(
                        "skipIfAbsent names \"{}\", which is not one of the index's \
                         properties",
                        skip_property
                    )));
                };
                skip_positions.push((position, skip_property));
            }
            skip_positions.sort_by_key(|(position, _)| *position);
            skip_if_absent_properties = skip_positions
                .into_iter()
                .map(|(_, skip_property)| skip_property)
                .collect();
        }

        // Resolve each ranking's object form against the property list.
        // Naming the *last* property is the terminal form spelled longhand —
        // folded into the boolean so the `*_at` vectors hold only non-terminal
        // levels and downstream code never handles two spellings of one
        // layout. Any number of levels may be named; each resolved vector is
        // sorted into index-property order so two spellings of one
        // declaration parse identically. (The boolean and object spellings
        // cannot conflict: a repeated key keeps its last spelling.)
        //
        // Whether the Sum and Avg axes were written in the object form is read
        // first, before the folding drops a last-property `at` into the
        // boolean: the form itself is what only a `summableOffCountIndex`
        // index admits.
        let ranked_summable_object_form = ranked_summable.is_object_form();
        let ranked_averageable_object_form = ranked_averageable.is_object_form();
        let (mut ranked_countable, mut ranked_countable_at) =
            ranked_countable.resolve(RANKED_COUNTABLE, &index_properties)?;
        let (mut ranked_summable, mut ranked_summable_at) =
            ranked_summable.resolve(RANKED_SUMMABLE, &index_properties)?;
        let (ranked_averageable, ranked_averageable_at) =
            ranked_averageable.resolve(RANKED_AVERAGEABLE, &index_properties)?;

        // A prefix-level Count ranking works by making every level from the
        // named property down to the terminal count-bearing, so each write's
        // count delta propagates up to the prefix level's secondary. A sum
        // axis on the same index would need the terminal's sum-bearing tree
        // to contribute *count* through that chain, which its tree types
        // cannot express — the combination has no coherent layout. (The
        // terminal boolean form composes with the other axes as before.)
        //
        // A `summableOffCountIndex` index is the exception: its chain is fed
        // by the counters, which carry their sums to every ranked level (and
        // counts too where an average ranking makes the chain count-and-sum;
        // a Sum ranking alone lays sum trees), so it takes the object form on
        // all three axes and combines them freely. No other index carries a
        // sum up a chain, so on any other index the Sum and Avg axes stay
        // terminal.
        if summable_off_count_index.is_none() {
            if ranked_summable_object_form || ranked_averageable_object_form {
                return Err(DataContractError::InvalidContractStructure(
                    "rankedSummable's and rankedAverageable's `at` form is only allowed on a \
                     summableOffCountIndex index: only its counters carry a sum up the levels \
                     of an index; on any other index the sum and average rankings stay at the \
                     last property"
                        .to_string(),
                ));
            }
            if !ranked_countable_at.is_empty() && (ranked_summable || ranked_averageable) {
                return Err(DataContractError::InvalidContractStructure(
                    "rankedCountable's `at` form cannot be combined with rankedSummable or \
                     rankedAverageable: the prefix level ranks by the subtree count chain, which \
                     cannot carry a sum axis"
                        .to_string(),
                ));
            }
        } else {
            // A count ranking orders groups by `count(*)`, the documents in
            // them. On a `summableOffCountIndex` index those are its sums
            // (its count trees count groups), so `rankedCountable` declares
            // the ranking `rankedSummable` does: its levels merge into the
            // Sum axis, which a ranked `count(*)` and a ranked `sum(<source>)`
            // both read.
            ranked_summable |= mem::take(&mut ranked_countable);
            for level in mem::take(&mut ranked_countable_at) {
                if !ranked_summable_at.contains(&level) {
                    ranked_summable_at.push(level);
                }
            }
            ranked_summable_at.sort_by_key(|level| {
                index_properties
                    .iter()
                    .position(|property| &property.name == level)
            });
        }

        // Desugar `averageable` / `rangeAverageable` into the
        // count + sum flags they're shorthand for. Conflict rules:
        // - `averageable` + `summable` must name the same property (or
        //   `summable` must be absent). They're describing the same
        //   on-disk layout from two different angles; differing names
        //   are an authoring mistake.
        // - `averageable` + `countable: notCountable` is a conflict —
        //   `averageable` implies countable but the author explicitly
        //   said no. Setting `countable` to `countable` or
        //   `countableAllowingOffset` alongside `averageable` is fine
        //   because they agree.
        // - `rangeAverageable: true` requires `averageable` to be set
        //   (mirrors `rangeSummable` requires `summable`). Caught via
        //   the existing range_summable check after the merge below.
        if let Some(avg_prop) = &averageable {
            if let Some(sum_prop) = &summable {
                if sum_prop != avg_prop {
                    return Err(DataContractError::InvalidContractStructure(format!(
                        "averageable=\"{}\" conflicts with summable=\"{}\": both flags name \
                         the property whose values are aggregated into the index's sum tree, \
                         so they must agree (or only one should be set — averageable is \
                         shorthand for countable + summable on the same property)",
                        avg_prop, sum_prop,
                    )));
                }
            }
            // `averageable` implies countable. Three cases:
            //  1. `countable` not present in input → silently promote to
            //     `Countable` (this is the canonical shorthand: write
            //     just `averageable: "x"` to get countable + summable).
            //  2. `countable` explicitly present and already countable
            //     (`"countable"` / `"countableAllowingOffset"`) → no-op,
            //     the author agreed.
            //  3. `countable` explicitly present as `"notCountable"` (or
            //     boolean `false`) → reject. The author actively said
            //     "not countable" while also saying "averageable" — a
            //     direct contradiction we surface rather than silently
            //     override.
            if !countable_was_explicit {
                countable = IndexCountability::Countable;
            } else if !countable.is_countable() {
                return Err(DataContractError::InvalidContractStructure(format!(
                    "averageable=\"{}\" implies the index must be countable, but `countable` \
                     is explicitly set to a non-countable value. Remove the explicit \
                     `countable: \"notCountable\"` (or set it to `\"countable\"` / \
                     `\"countableAllowingOffset\"`); averageable is shorthand for \
                     countable + summable on the named property.",
                    avg_prop,
                )));
            }
            // Promote `summable` to the same property.
            summable = Some(avg_prop.clone());
        } else if range_averageable {
            return Err(DataContractError::InvalidContractStructure(
                "rangeAverageable: true requires averageable: \"<prop>\" to name the integer \
                 property to average; rangeAverageable on its own has no property to aggregate"
                    .to_string(),
            ));
        }
        if range_averageable {
            // `rangeAverageable: true` ⇒ both range axes opt in.
            // Reject explicit-`false` contradictions on either range
            // axis — silently flipping the author's explicit value
            // would emit on-disk layout the author didn't ask for.
            // Omitted (default-false) flags are promoted silently;
            // explicit `true` is a redundant no-op.
            if range_countable_was_explicit && !range_countable {
                return Err(DataContractError::InvalidContractStructure(
                    "rangeAverageable: true conflicts with explicit rangeCountable: false: \
                     rangeAverageable is shorthand for rangeCountable + rangeSummable on \
                     the averageable property. Remove the explicit `rangeCountable: false` \
                     (or drop rangeAverageable in favor of rangeSummable alone)."
                        .to_string(),
                ));
            }
            if range_summable_was_explicit && !range_summable {
                return Err(DataContractError::InvalidContractStructure(
                    "rangeAverageable: true conflicts with explicit rangeSummable: false: \
                     rangeAverageable is shorthand for rangeCountable + rangeSummable on \
                     the averageable property. Remove the explicit `rangeSummable: false` \
                     (or drop rangeAverageable in favor of rangeCountable alone)."
                        .to_string(),
                ));
            }
            range_countable = true;
            range_summable = true;
        }

        // `rangeCountable` is additive on top of `countable`: it changes how
        // the index's tree is laid out (property-name → ProvableCountTree,
        // value level → CountTree, sibling continuations → NonCounted) so
        // that range-count queries can be answered in O(log n). It is
        // meaningless without the underlying countability, so from
        // generation 3 it implies it: an omitted `countable` is promoted to
        // `Countable` (an explicit `CountableAllowingOffset` is kept, since
        // it still picks the value level's tree), exactly as the
        // doctype-level `rangeCountable` implies `documentsCountable` and as
        // `averageable` promotes `countable` above. An explicit
        // `notCountable` beside `rangeCountable: true` says two opposite
        // things and is rejected. Earlier generations keep demanding an
        // explicit countable `countable`, matching the `rangeCountable` →
        // `countable` row of their frozen meta-schemas.
        if range_countable && !countable.is_countable() {
            if range_countable_implies_countable && !countable_was_explicit {
                countable = IndexCountability::Countable;
            } else if range_countable_implies_countable {
                return Err(DataContractError::InvalidContractStructure(
                    "rangeCountable: true implies a countable index, but `countable` is \
                     explicitly set to a non-countable value. Remove the explicit \
                     `countable: \"notCountable\"` (or set it to `\"countable\"` / \
                     `\"countableAllowingOffset\"`)"
                        .to_string(),
                ));
            } else {
                return Err(DataContractError::InvalidContractStructure(
                    "rangeCountable requires countable to be \"countable\" or \
                     \"countableAllowingOffset\"; range-count queries only make \
                     sense on a count-bearing index"
                        .to_string(),
                ));
            }
        }

        // `rangeSummable` is additive on top of `summable`: it changes how
        // the index's tree is laid out (property-name → ProvableSumTree,
        // value level → SumTree, sibling continuations →
        // NonCountedItemWithSumItem) so that range-sum queries can be
        // answered in O(log n). It's meaningless without the underlying
        // summability.
        if range_summable && summable.is_none() && summable_off_count_index.is_none() {
            return Err(DataContractError::InvalidContractStructure(
                "rangeSummable requires summable to be set to a property name (or \
                 summableOffCountIndex to an index); range-sum queries only make sense on a \
                 sum-bearing index"
                    .to_string(),
            ));
        }

        // A `summableOffCountIndex` index keeps one counter per group in the
        // tree of its last property, which only `rangeSummable` makes a sum
        // tree. Checked before the ranking prerequisites: its
        // `rankedCountable` was merged into the Sum axis, so their message
        // would name `rankedSummable`, a keyword the author may not have
        // written.
        if summable_off_count_index.is_some() && !range_summable {
            return Err(DataContractError::InvalidContractStructure(format!(
                "index {}: a summableOffCountIndex index needs rangeSummable: true; the counters \
                 live in the tree of the last property, which only rangeSummable makes a sum tree",
                name.as_deref().unwrap_or("(unnamed)"),
            )));
        }

        // The ranking axes are checked after the `averageable` /
        // `rangeAverageable` desugar above, so they see the *resolved* range
        // flags: both the sugar form (`averageable` + `rangeAverageable`) and
        // the explicit longhand (`countable` + `summable` + `rangeCountable` +
        // `rangeSummable`) satisfy them identically.
        //
        // Each ranked flag adds one ordered secondary tree keyed by the
        // aggregate the corresponding range axis already maintains per group,
        // so the range axis is a hard prerequisite: without it the terminal
        // property-name tree carries no per-group aggregate to rank by.
        if (ranked_countable || !ranked_countable_at.is_empty()) && !range_countable {
            return Err(DataContractError::InvalidContractStructure(
                "rankedCountable requires rangeCountable: true; ranking groups by \
                 count needs the per-group counts the range-count layout \
                 maintains"
                    .to_string(),
            ));
        }

        if (ranked_summable || !ranked_summable_at.is_empty()) && !range_summable {
            return Err(DataContractError::InvalidContractStructure(
                "rankedSummable requires rangeSummable: true; ranking groups by \
                 sum needs the per-group sums the range-sum layout maintains"
                    .to_string(),
            ));
        }

        // `rangeAverageable` semantics = both range axes (that is exactly what
        // the sugar desugars into), which transitively pulls in `countable`
        // and `summable` through the two checks above.
        if (ranked_averageable || !ranked_averageable_at.is_empty())
            && !(range_countable && range_summable)
        {
            return Err(DataContractError::InvalidContractStructure(
                "rankedAverageable requires rangeAverageable semantics — both \
                 rangeCountable and rangeSummable must be in effect (declare \
                 `averageable` + `rangeAverageable`, or the explicit `countable` \
                 + `summable` + `rangeCountable` + `rangeSummable` longhand); \
                 ranking groups by average needs both the per-group counts and \
                 the per-group sums"
                    .to_string(),
            ));
        }

        let any_ranked_axis = ranked_countable
            || !ranked_countable_at.is_empty()
            || ranked_summable
            || !ranked_summable_at.is_empty()
            || ranked_averageable
            || !ranked_averageable_at.is_empty();

        // Ranking orders groups (the distinct values of the index's last
        // property) by a per-group aggregate. On a unique index every group
        // holds at most one document, so every ranked ordering degenerates to
        // a constant-per-group ordering that a plain range query already
        // serves — while still paying for an indexed tree and its secondary
        // maintenance on every write. Contested indexes are unique by
        // construction (checked above).
        if any_ranked_axis && unique {
            return Err(DataContractError::InvalidContractStructure(
                "ranked aggregates are not supported on unique indexes: each \
                 group of a unique index contains at most one document, so \
                 there is nothing meaningful to rank"
                    .to_string(),
            ));
        }

        // Ranked aggregates are allowed on compound indexes, with
        // **per-prefix** semantics: the ranked flags land on the index's
        // TERMINAL property-name level (see `IndexLevelTypeInfo`), so a
        // ranked `[identityId, class]` maintains one ordered secondary per
        // `identityId` value — each ordering that identity's `class` groups
        // by the group aggregate. There is deliberately no global
        // cross-prefix ordering; the query surfaces require every leading
        // property to be pinned by a `where` clause (`==`, at most one of
        // them a bounded `IN` whose branches are merged client-visibly).
        //
        // One compound shape stays structurally impossible and is rejected
        // per document type (all indexes are needed to see it): a compound
        // ranked index whose full leading prefix also terminates a separate
        // countable/summable index. That check lives with the document
        // type's index collection — see `validate_no_ranked_prefix_overlap`
        // in `try_from_schema::common`.

        // `nullSearchable: false` suppresses the terminal reference for a
        // document that leaves the indexed property out — but the document
        // index walker has already created that document's value tree by the
        // time the terminal handler declines. Under a ranked index that value
        // tree is an entry of a grovedb indexed primary, so the secondary
        // mirrors it as a group whose aggregates are all zero: an
        // authenticated TOP/BOTTOM answer would contain a group the index is
        // supposed to exclude, with no document behind it. `nullSearchable`
        // is only ever `false` when the contract says so explicitly — the
        // default is `true` — and under `true` the null documents get their
        // real reference and form a legitimate rankable group, which is the
        // combination authors actually want.
        if any_ranked_axis && !null_searchable {
            return Err(DataContractError::InvalidContractStructure(
                "ranked aggregates are not supported with nullSearchable: false: a \
                 document missing the indexed property still creates the null group's \
                 value tree, but its reference is suppressed, so the ranking would \
                 expose a phantom group with zero aggregates and no documents behind \
                 it. Leave nullSearchable at its default (true), where documents with \
                 a null value form a real, rankable group"
                    .to_string(),
            ));
        }

        let bucketed_index_shape = BucketedIndexShape {
            unique,
            contested: contested_index.is_some(),
            any_ranked_axis,
            ranked_countable_at: &ranked_countable_at,
            null_searchable,
            index_properties: &index_properties,
        };

        // A time-range transform buckets the index's *first* property. The
        // rules every bucketing grid shares run in `validate_bucket_grid`;
        // the ones below are the time grid's own. The rule that needs the
        // schema (the source is a required system timestamp) is checked in
        // `try_from_schema`.
        if let Some(transform) = &time_range {
            validate_bucket_grid(
                BucketGridDeclaration {
                    keyword: TIME_RANGE,
                    source: &transform.source,
                    range: transform.range_seconds,
                    step: transform.step_seconds,
                    phase: transform.phase_seconds,
                },
                &bucketed_index_shape,
            )?;
            // Non-overlapping windows are still only safe over an *immutable*
            // source. Uniqueness validation probes the bucket the candidate
            // document's timestamp falls into and leans on `allow_original`:
            // a document may keep occupying its own slot unless one of the
            // index's values changed, in which case the tuple moved and the
            // new one must be free. `$createdAt` never changes across a
            // revision, so the bucket component is fixed and the tuple can
            // only move through the index's other properties — exactly the
            // changes the uniqueness request reports. `$updatedAt` /
            // `$transferredAt` change on *every* revision, silently migrating
            // the document to a new bucket; validating that would need the old
            // bucket alongside the new one to know which slot is being
            // vacated, and the uniqueness request carries only the new
            // timestamps. Rejected here rather than half-checked; liftable
            // once the request plumbs the previous timestamp through.
            if unique && transform.source != property_names::CREATED_AT {
                return Err(DataContractError::InvalidContractStructure(format!(
                    "a unique timeRange index requires \"{}\" as its source, not \"{}\": \
                     \"{}\" is immutable across updates, so a document's bucket is fixed and \
                     the uniqueness tuple only moves when the index's other properties change. \
                     A mutable timestamp source would move the document to a new bucket on \
                     every revision, which uniqueness validation cannot check without tracking \
                     the old bucket",
                    property_names::CREATED_AT,
                    transform.source,
                    property_names::CREATED_AT
                )));
            }
            // A TTL below the window length would expire a bucket that can
            // still receive writes: `$createdAt` is consensus-assigned from
            // block time, so a document entering the grid lands in every
            // window containing *now* — the oldest of which started up to
            // `range` ago. `ttl >= range` is the invariant that lets the
            // cleanup, the delete walker's expired-entry skip and the
            // `oldest` selector all assume a live window can never be
            // expired. The upper bound (SystemLimits) is checked at the
            // document-type level, where the platform version is in scope.
            if let Some(ttl_seconds) = transform.ttl_seconds {
                if ttl_seconds < transform.range_seconds {
                    return Err(DataContractError::InvalidContractStructure(format!(
                        "timeRange.ttl ({} seconds) must be at least the window length \
                         ({} seconds): a window still able to receive consensus-timestamped \
                         writes can never be expired",
                        ttl_seconds, transform.range_seconds
                    )));
                }
            }
            // The window is declared in seconds but every quantity it is
            // measured against — the source timestamps, the bucket starts, the
            // stored index keys — is a millisecond timestamp, so a parameter is
            // only usable if scaling it by 1_000 still fits in a `u64`.
            // Rejecting the unscalable ones here is what lets the transform's
            // `*_ms` accessors saturate instead of returning a `Result` no
            // validated contract could ever trip.
            for (field, seconds) in [
                ("range", transform.range_seconds),
                ("step", transform.step_seconds),
                ("phase", transform.phase_seconds),
                ("ttl", transform.ttl_seconds.unwrap_or(0)),
            ] {
                if seconds > u64::MAX / 1_000 {
                    return Err(DataContractError::InvalidContractStructure(format!(
                        "timeRange.{} ({} seconds) is too large to express in milliseconds",
                        field, seconds
                    )));
                }
            }
            // `phase < step` alone is not enough: the region `[0, phase)` is
            // outside every window (bucket starts are `phase + k*step`,
            // k >= 0), and with a huge step the phase — while still a valid
            // sub-step alignment — could land years in the future (e.g.
            // `step = 2_000_000_000s`, `phase = 1_900_000_000s` ≈ 2030),
            // leaving every present-day timestamp without index entries and
            // silently bypassing unique constraints until the phase passes.
            // Capping the phase at one year keeps the uncovered region
            // strictly inside 1970–1971 — decades before any Platform block
            // time, and `$createdAt` & co are consensus-validated against
            // block time — so no valid document timestamp can ever precede
            // the first bucket. One year covers every alignment use case
            // (time-of-day, weekday, month and year boundaries, timezones).
            if transform.phase_seconds >= MAX_TIME_RANGE_PHASE_SECONDS {
                return Err(DataContractError::InvalidContractStructure(format!(
                    "timeRange.phase ({} seconds) must be less than one year ({} seconds): \
                     the phase aligns window boundaries, and a larger value would leave \
                     valid document timestamps before the grid's first bucket, outside \
                     every window",
                    transform.phase_seconds, MAX_TIME_RANGE_PHASE_SECONDS
                )));
            }
            // The overlap-factor cap is NOT checked here: it is a versioned
            // system limit (`SystemLimits::max_time_range_overlap_factor`),
            // and this parser has no platform version. It is enforced at
            // contract registration in `try_from_schema`, like the other
            // versioned index limits; this function keeps only the structural
            // rules that hold at every version.
        }

        // An integer-range transform buckets the index's first property by
        // value. The rules that need the document schema (the source is a
        // required integer property of at most 64 bits) or the platform
        // version (the overlap cap) live in `try_from_schema`. There is no
        // `ttl`: windows over values never age. Unlike a time-range source, a
        // mutable integer source may be unique: the uniqueness probe reads
        // the document's new value, and a document found alone in its new
        // window is the one being updated (see `validate_uniqueness_of_data`
        // v1).
        if let Some(transform) = &integer_range {
            if time_range.is_some() {
                return Err(DataContractError::InvalidContractStructure(
                    "an index cannot declare both timeRange and integerRange: each buckets the \
                     index's first property"
                        .to_string(),
                ));
            }
            validate_bucket_grid(
                BucketGridDeclaration {
                    keyword: INTEGER_RANGE,
                    source: &transform.source,
                    range: transform.range,
                    step: transform.step,
                    phase: transform.phase,
                },
                &bucketed_index_shape,
            )?;
        }

        // A `summableOffCountIndex` index (its `rangeSummable` checked above):
        // its sum is the counters, so it names no summed property. It keeps no entries, so it takes no terminal,
        // no offset-paginated member bucket, and nothing that buckets or
        // ages entries.
        if let Some(source) = &summable_off_count_index {
            let refusal = if summable.is_some() {
                Some("names no summable or averageable property; what it sums is the source index's count")
            } else if terminal.is_some() {
                Some("takes no terminal; it keeps no entry per document")
            } else if index_properties.is_empty() {
                Some("needs properties; the counters are kept per group of them")
            } else if countable == IndexCountability::CountableAllowingOffset {
                Some("cannot be countableAllowingOffset; it has no members to page through")
            } else if time_range.is_some() || integer_range.is_some() {
                Some("cannot declare timeRange or integerRange; its groups are fixed by the source index")
            } else if outlives_delete {
                Some("cannot outlive deletes; every delete takes its count back")
            } else if unique || contested_index.is_some() {
                Some("cannot be unique or contested")
            } else if name.as_deref() == Some(source.as_str()) {
                Some("cannot name itself")
            } else {
                None
            };
            if let Some(refusal) = refusal {
                return Err(DataContractError::InvalidContractStructure(format!(
                    "index {}: a summableOffCountIndex index {}",
                    name.as_deref().unwrap_or("(unnamed)"),
                    refusal
                )));
            }
        }

        // If the index didn't have a name, derive one deterministically from
        // its properties and their directions. Every document meta-schema
        // (v0/v1/v2) requires `name`, so an unnamed index can only reach this
        // point when schema validation is skipped (check_tx, legacy fixtures,
        // client-side parses of contracts that could never register); a random
        // name here would make two parses of the same contract disagree on the
        // index name and on the iteration order of the name-keyed indices map.
        // Properties are joined with `|`, which cannot appear in a validated
        // property path (path segments match `^[a-zA-Z0-9-_]{1,64}$`, joined
        // by `.`, plus `$`-prefixed system properties), so two distinct index
        // declarations can never derive the same name; only true duplicate
        // declarations collide and collapse to one entry in the name-keyed
        // map, which is the right outcome for a duplicate index.
        let name = name.unwrap_or_else(|| {
            if index_properties.is_empty() {
                "index".to_string()
            } else {
                index_properties
                    .iter()
                    .map(|property| {
                        format!(
                            "{}_{}",
                            property.name,
                            if property.ascending { "asc" } else { "desc" }
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("|")
            }
        });

        Ok(Index {
            name,
            properties: index_properties,
            unique,
            null_searchable,
            contested_index,
            countable,
            range_countable,
            summable,
            range_summable,
            ranked_countable,
            ranked_countable_at,
            ranked_summable,
            ranked_averageable,
            ranked_summable_at,
            ranked_averageable_at,
            time_range,
            integer_range,
            terminal,
            preallocated,
            outlives_delete,
            skip_if_absent,
            skip_if_absent_properties,
            summable_off_count_index,
            indexed_array: None,
        })
    }
}

impl IndexProperty {
    pub fn from_platform_value(
        index_property_map: &[(Value, Value)],
    ) -> Result<Self, DataContractError> {
        // The document meta-schema enforces `minProperties: 1` /
        // `maxProperties: 1` on each index property object, but that
        // validation is skipped in check_tx (full_validation=false), so a
        // crafted contract can reach this point with an empty or oversized
        // map. Guard explicitly to avoid panicking on an out-of-bounds index.
        if index_property_map.len() != 1 {
            return Err(DataContractError::InvalidContractStructure(
                "index property entry must contain exactly one key/value".to_string(),
            ));
        }
        let property = &index_property_map[0];

        let key = property
            .0 // key
            .as_text()
            .ok_or(DataContractError::KeyWrongType(
                "key should be of type string".to_string(),
            ))?;
        let value = property
            .1 // value
            .as_text()
            .ok_or(DataContractError::ValueWrongType(
                "value should be of type string".to_string(),
            ))?;

        let ascending = value == "asc";

        Ok(IndexProperty {
            name: key.to_string(),
            ascending,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_index_property(name: &str, ascending: bool) -> IndexProperty {
        IndexProperty {
            name: name.to_string(),
            ascending,
        }
    }

    pub(super) fn make_index(name: &str, properties: Vec<(&str, bool)>, unique: bool) -> Index {
        Index {
            name: name.to_string(),
            properties: properties
                .into_iter()
                .map(|(n, asc)| make_index_property(n, asc))
                .collect(),
            unique,
            null_searchable: true,
            contested_index: None,
            countable: IndexCountability::NotCountable,
            range_countable: false,
            summable: None,
            range_summable: false,
            ranked_countable: false,
            ranked_countable_at: vec![],
            ranked_summable_at: Vec::new(),
            ranked_averageable_at: Vec::new(),
            ranked_summable: false,
            ranked_averageable: false,
            time_range: None,
            integer_range: None,
            terminal: None,
            preallocated: false,
            outlives_delete: false,
            skip_if_absent: false,
            skip_if_absent_properties: Vec::new(),
            summable_off_count_index: None,
            indexed_array: None,
        }
    }

    // -----------------------------------------------------------------------
    // timeRange parsing + structural validation tests
    // -----------------------------------------------------------------------

    /// `time_range` is `(on, range, step)` with the window parameters in the
    /// seconds the contract grammar declares them in.
    fn index_value_map(
        first_property: &str,
        time_range: Option<(&str, u64, u64)>,
    ) -> Vec<(Value, Value)> {
        let property = Value::Map(vec![(
            Value::Text(first_property.to_string()),
            Value::Text("asc".to_string()),
        )]);
        let hashtag = Value::Map(vec![(
            Value::Text("hashtag".to_string()),
            Value::Text("asc".to_string()),
        )]);

        let mut map = vec![
            (
                Value::Text("name".to_string()),
                Value::Text("trending".to_string()),
            ),
            (
                Value::Text("properties".to_string()),
                Value::Array(vec![property, hashtag]),
            ),
        ];

        if let Some((on, range, step)) = time_range {
            map.push((
                Value::Text("timeRange".to_string()),
                Value::Map(vec![
                    (Value::Text("on".to_string()), Value::Text(on.to_string())),
                    (Value::Text("range".to_string()), Value::U64(range)),
                    (Value::Text("step".to_string()), Value::U64(step)),
                ]),
            ));
        }

        map
    }

    /// [`index_value_map`] with one extra `timeRange` key — for the `phase`
    /// tests and for pinning that removed keys (like the pre-phase-era
    /// `origin`) fall through to the unknown-field rejection.
    fn index_value_map_with_extra_time_range_key(
        range: u64,
        step: u64,
        key: &str,
        value: u64,
    ) -> Vec<(Value, Value)> {
        let mut map = index_value_map("$createdAt", Some(("$createdAt", range, step)));
        let Some((_, Value::Map(time_range))) = map
            .iter_mut()
            .find(|(k, _)| k.as_text() == Some("timeRange"))
        else {
            panic!("the helper always builds a timeRange map");
        };
        time_range.push((Value::Text(key.to_string()), Value::U64(value)));
        map
    }

    /// `phase` parses into the transform, and its being strictly less than
    /// `step` is a structural rule — a larger value is a redundant spelling
    /// of `phase % step` and is rejected rather than normalized, so the
    /// contract, the transform and the storage key all carry one number.
    #[test]
    fn time_range_phase_parses_and_must_be_less_than_step() {
        let map = index_value_map_with_extra_time_range_key(21_600, 7_200, "phase", 3_600);
        let index = Index::try_from_value_map(
            map.as_slice(),
            IndexGrammarAdmissions {
                ranked: false,
                time_range: true,
                integer_range: true,
                terminal: false,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: false,
                no_locking_resolution: false,
            },
        )
        .expect("should parse");
        let transform = index.time_range.expect("time_range should be set");
        assert_eq!(transform.phase_seconds, 3_600);

        // phase == step: one whole step of shift reproduces the identical
        // grid, so this is the smallest redundant spelling.
        let map = index_value_map_with_extra_time_range_key(21_600, 7_200, "phase", 7_200);
        let err = Index::try_from_value_map(
            map.as_slice(),
            IndexGrammarAdmissions {
                ranked: false,
                time_range: true,
                integer_range: true,
                terminal: false,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: false,
                no_locking_resolution: false,
            },
        )
        .unwrap_err();
        assert!(matches!(
            err,
            DataContractError::InvalidContractStructure(_)
        ));

        let map = index_value_map_with_extra_time_range_key(21_600, 7_200, "phase", 10_000);
        let err = Index::try_from_value_map(
            map.as_slice(),
            IndexGrammarAdmissions {
                ranked: false,
                time_range: true,
                integer_range: true,
                terminal: false,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: false,
                no_locking_resolution: false,
            },
        )
        .unwrap_err();
        assert!(matches!(
            err,
            DataContractError::InvalidContractStructure(_)
        ));
    }

    /// The `preallocated` keyword parses as a boolean under the
    /// generation-3 admission, rejects every other value shape, and falls
    /// through to the unknown-property arm without the admission — the
    /// same two-sided gating `terminal` and the ranked keywords carry.
    #[test]
    fn preallocated_parses_as_boolean_and_is_gated_by_admission() {
        let admitted = IndexGrammarAdmissions {
            ranked: false,
            time_range: false,
            integer_range: false,
            terminal: false,
            preallocated: true,
            outlives_delete: false,
            skip_if_absent: false,
            summable_off_count_index: false,
            range_countable_implies_countable: false,
            no_locking_resolution: false,
        };

        let mut map = index_value_map("postId", None);
        map.push((Value::Text("preallocated".to_string()), Value::Bool(true)));
        let index =
            Index::try_from_value_map(map.as_slice(), admitted).expect("boolean should parse");
        assert!(index.preallocated);

        // Any non-boolean value is a wrong type, not a silent default.
        let mut map = index_value_map("postId", None);
        map.push((
            Value::Text("preallocated".to_string()),
            Value::Text("yes".to_string()),
        ));
        let err = Index::try_from_value_map(map.as_slice(), admitted).unwrap_err();
        assert!(matches!(err, DataContractError::ValueWrongType(_)));

        // Without the admission the key is not part of the grammar at all
        // and dies on the unknown-property arm, byte-identical to how a
        // pre-generation-3 node rejects it.
        let mut map = index_value_map("postId", None);
        map.push((Value::Text("preallocated".to_string()), Value::Bool(true)));
        let err = Index::try_from_value_map(
            map.as_slice(),
            IndexGrammarAdmissions {
                ranked: false,
                time_range: false,
                integer_range: false,
                terminal: false,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: false,
                no_locking_resolution: false,
            },
        )
        .unwrap_err();
        assert!(matches!(err, DataContractError::ValueWrongType(_)));
    }

    /// `phase < step` alone is not enough: on a huge step a sub-step phase
    /// can sit years in the *future*, leaving every present-day timestamp
    /// before the grid's first bucket — unindexed, and free to bypass a
    /// unique constraint. The one-year cap closes that: the uncovered
    /// region stays inside 1970–1971, unreachable for consensus-validated
    /// timestamps.
    #[test]
    fn time_range_phase_is_capped_at_one_year_even_when_the_step_allows_more() {
        // The reported exploit shape: overlap factor 1, everything scalable,
        // phase < step — but the phase anchor lands around 2030, so a unique
        // index would silently skip every document until then.
        let map = index_value_map_with_extra_time_range_key(
            2_000_000_000,
            2_000_000_000,
            "phase",
            1_900_000_000,
        );
        let err = Index::try_from_value_map(
            map.as_slice(),
            IndexGrammarAdmissions {
                ranked: false,
                time_range: true,
                integer_range: true,
                terminal: false,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: false,
                no_locking_resolution: false,
            },
        )
        .unwrap_err();
        assert!(matches!(
            err,
            DataContractError::InvalidContractStructure(_)
        ));

        // Just under the cap on the same huge step parses fine.
        let map = index_value_map_with_extra_time_range_key(
            2_000_000_000,
            2_000_000_000,
            "phase",
            MAX_TIME_RANGE_PHASE_SECONDS - 1,
        );
        let index = Index::try_from_value_map(
            map.as_slice(),
            IndexGrammarAdmissions {
                ranked: false,
                time_range: true,
                integer_range: true,
                terminal: false,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: false,
                no_locking_resolution: false,
            },
        )
        .expect("should parse");
        assert_eq!(
            index.time_range.expect("transform set").phase_seconds,
            MAX_TIME_RANGE_PHASE_SECONDS - 1
        );

        // Exactly the cap is rejected (exclusive bound).
        let map = index_value_map_with_extra_time_range_key(
            2_000_000_000,
            2_000_000_000,
            "phase",
            MAX_TIME_RANGE_PHASE_SECONDS,
        );
        let err = Index::try_from_value_map(
            map.as_slice(),
            IndexGrammarAdmissions {
                ranked: false,
                time_range: true,
                integer_range: true,
                terminal: false,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: false,
                no_locking_resolution: false,
            },
        )
        .unwrap_err();
        assert!(matches!(
            err,
            DataContractError::InvalidContractStructure(_)
        ));
    }

    /// The pre-phase grammar's `origin` key no longer exists: it named an
    /// absolute grid anchor with beginning-of-time semantics the phase-only
    /// design dropped, so it must be rejected as an unknown field rather
    /// than silently ignored.
    #[test]
    fn time_range_rejects_the_removed_origin_key() {
        let map = index_value_map_with_extra_time_range_key(21_600, 7_200, "origin", 3_600);
        let err = Index::try_from_value_map(
            map.as_slice(),
            IndexGrammarAdmissions {
                ranked: false,
                time_range: true,
                integer_range: true,
                terminal: false,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: false,
                no_locking_resolution: false,
            },
        )
        .unwrap_err();
        assert!(matches!(
            err,
            DataContractError::InvalidContractStructure(_)
        ));
    }

    /// Two grids over the same property produce distinct storage keys — the
    /// fork that lets them coexist as sibling index subtrees — and identical
    /// grids produce the identical key, so indexes sharing a grid share a
    /// level. Zero phase is spelled by omission; a declared phase appends
    /// the fourth part.
    #[test]
    fn time_range_storage_keys_are_grid_qualified() {
        let map = index_value_map("$createdAt", Some(("$createdAt", 21_600, 7_200)));
        let index = Index::try_from_value_map(
            map.as_slice(),
            IndexGrammarAdmissions {
                ranked: false,
                time_range: true,
                integer_range: true,
                terminal: false,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: false,
                no_locking_resolution: false,
            },
        )
        .expect("should parse");
        assert_eq!(index.level_key(0, "$createdAt"), "$createdAt#21600#7200");
        assert_eq!(
            index.level_key_for_property("$createdAt"),
            "$createdAt#21600#7200"
        );
        // non-first / non-source properties keep their bare names
        assert_eq!(index.level_key(1, "hashtag"), "hashtag");
        assert_eq!(index.level_key_for_property("hashtag"), "hashtag");

        let map = index_value_map_with_extra_time_range_key(21_600, 7_200, "phase", 3_600);
        let phased = Index::try_from_value_map(
            map.as_slice(),
            IndexGrammarAdmissions {
                ranked: false,
                time_range: true,
                integer_range: true,
                terminal: false,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: false,
                no_locking_resolution: false,
            },
        )
        .expect("should parse");
        assert_eq!(
            phased.level_key(0, "$createdAt"),
            "$createdAt#21600#7200#3600"
        );
        assert_ne!(
            phased.level_key(0, "$createdAt"),
            index.level_key(0, "$createdAt"),
            "different grids must fork into different levels"
        );
    }

    #[test]
    fn time_range_index_parses() {
        // A six-hour window refreshed every two hours.
        let map = index_value_map("$createdAt", Some(("$createdAt", 21_600, 7_200)));
        let index = Index::try_from_value_map(
            map.as_slice(),
            IndexGrammarAdmissions {
                ranked: false,
                time_range: true,
                integer_range: true,
                terminal: false,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: false,
                no_locking_resolution: false,
            },
        )
        .expect("should parse");
        let transform = index.time_range.expect("time_range should be set");
        assert_eq!(transform.source, "$createdAt");
        assert_eq!(transform.range_seconds, 21_600);
        assert_eq!(transform.step_seconds, 7_200);
        assert_eq!(transform.phase_seconds, 0);
        assert_eq!(transform.overlap_factor(), 3);
        // The parsed seconds are what the bucket math scales into the
        // millisecond domain the source timestamps live in.
        assert_eq!(transform.range_ms(), 21_600_000);
        assert_eq!(transform.step_ms(), 7_200_000);
    }

    #[test]
    fn time_range_rejects_non_multiple_range() {
        let map = index_value_map("$createdAt", Some(("$createdAt", 21_600, 7_000)));
        let err = Index::try_from_value_map(
            map.as_slice(),
            IndexGrammarAdmissions {
                ranked: false,
                time_range: true,
                integer_range: true,
                terminal: false,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: false,
                no_locking_resolution: false,
            },
        )
        .unwrap_err();
        assert!(matches!(
            err,
            DataContractError::InvalidContractStructure(_)
        ));
    }

    #[test]
    fn time_range_rejects_parameters_that_cannot_be_expressed_in_milliseconds() {
        // `range == step` keeps the overlap factor at 1 and the multiple check
        // satisfied, so the millisecond-expressibility guard is the only rule
        // that can reject this transform.
        let too_large = u64::MAX / 1_000 + 1;
        let map = index_value_map("$createdAt", Some(("$createdAt", too_large, too_large)));
        let err = Index::try_from_value_map(
            map.as_slice(),
            IndexGrammarAdmissions {
                ranked: false,
                time_range: true,
                integer_range: true,
                terminal: false,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: false,
                no_locking_resolution: false,
            },
        )
        .unwrap_err();
        match err {
            DataContractError::InvalidContractStructure(message) => {
                assert!(
                    message.contains("too large to express in milliseconds"),
                    "expected the millisecond-expressibility rejection, got: {message}"
                );
            }
            other => panic!("expected InvalidContractStructure, got: {other:?}"),
        }
    }

    #[test]
    fn time_range_parse_accepts_any_overlap_factor() {
        // The overlap-factor cap is a versioned system limit enforced at
        // contract registration (`try_from_schema`), not a structural parse
        // rule — this parser has no platform version to read it from. A
        // huge factor must therefore parse; registration is what rejects it.
        let map = index_value_map("$createdAt", Some(("$createdAt", 300, 1)));
        let index = Index::try_from_value_map(
            map.as_slice(),
            IndexGrammarAdmissions {
                ranked: false,
                time_range: true,
                integer_range: true,
                terminal: false,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: false,
                no_locking_resolution: false,
            },
        )
        .expect("the parser applies structural rules only");
        assert_eq!(
            index
                .time_range
                .expect("time_range should be set")
                .overlap_factor(),
            300
        );
    }

    #[test]
    fn time_range_rejects_source_not_first_property() {
        // `on` names a property that is not the first index property
        let map = index_value_map("$createdAt", Some(("hashtag", 60, 20)));
        let err = Index::try_from_value_map(
            map.as_slice(),
            IndexGrammarAdmissions {
                ranked: false,
                time_range: true,
                integer_range: true,
                terminal: false,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: false,
                no_locking_resolution: false,
            },
        )
        .unwrap_err();
        assert!(matches!(
            err,
            DataContractError::InvalidContractStructure(_)
        ));
    }

    #[test]
    fn time_range_rejects_zero_step() {
        let map = index_value_map("$createdAt", Some(("$createdAt", 60, 0)));
        let err = Index::try_from_value_map(
            map.as_slice(),
            IndexGrammarAdmissions {
                ranked: false,
                time_range: true,
                integer_range: true,
                terminal: false,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: false,
                no_locking_resolution: false,
            },
        )
        .unwrap_err();
        assert!(matches!(
            err,
            DataContractError::InvalidContractStructure(_)
        ));
    }

    #[test]
    fn time_range_rejects_null_searchable_false() {
        let mut map = index_value_map("$createdAt", Some(("$createdAt", 21_600, 7_200)));
        map.push((
            Value::Text("nullSearchable".to_string()),
            Value::Bool(false),
        ));
        let err = Index::try_from_value_map(
            map.as_slice(),
            IndexGrammarAdmissions {
                ranked: false,
                time_range: true,
                integer_range: true,
                terminal: false,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: false,
                no_locking_resolution: false,
            },
        )
        .unwrap_err();
        assert!(matches!(
            err,
            DataContractError::InvalidContractStructure(_)
        ));
    }

    #[test]
    fn time_range_rejects_ranked_flags() {
        // Ranked queries exclude bucketed indexes, so the combination would
        // maintain ranked secondaries no query can ever select. The index is
        // otherwise a fully valid ranked shape (single property, countable +
        // rangeCountable), so the ranked-prerequisite checks pass and the
        // rejection under test is the one that fires.
        let property = Value::Map(vec![(
            Value::Text("$createdAt".to_string()),
            Value::Text("asc".to_string()),
        )]);
        let map = vec![
            (
                Value::Text("name".to_string()),
                Value::Text("busiestBuckets".to_string()),
            ),
            (
                Value::Text("properties".to_string()),
                Value::Array(vec![property]),
            ),
            (Value::Text("countable".to_string()), Value::Bool(true)),
            (Value::Text("rangeCountable".to_string()), Value::Bool(true)),
            (
                Value::Text("rankedCountable".to_string()),
                Value::Bool(true),
            ),
            (
                Value::Text("timeRange".to_string()),
                Value::Map(vec![
                    (
                        Value::Text("on".to_string()),
                        Value::Text("$createdAt".to_string()),
                    ),
                    (Value::Text("range".to_string()), Value::U64(21_600)),
                    (Value::Text("step".to_string()), Value::U64(7_200)),
                ]),
            ),
        ];
        let err = Index::try_from_value_map(
            map.as_slice(),
            IndexGrammarAdmissions {
                ranked: true,
                time_range: true,
                integer_range: true,
                terminal: true,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: true,
                no_locking_resolution: false,
            },
        )
        .unwrap_err();
        match err {
            DataContractError::InvalidContractStructure(message) => {
                assert!(
                    message.contains("cannot be ranked"),
                    "expected the timeRange-vs-ranked rejection, got: {message}"
                );
            }
            other => panic!("expected InvalidContractStructure, got: {other:?}"),
        }
    }

    /// One day as the contract grammar declares a window (seconds), aligned to
    /// the epoch: `range == step`, so the windows tile time without
    /// overlapping and every document lands in exactly one.
    const ONE_DAY_SECONDS: u64 = 24 * 3_600;

    #[test]
    fn unique_time_range_index_parses_for_non_overlapping_windows_on_created_at() {
        // "one post per author per day": the bucket is a genuine partition of
        // time, so at most one document per (day, hashtag) is a constraint the
        // storage layout can actually hold.
        let mut map = index_value_map(
            "$createdAt",
            Some(("$createdAt", ONE_DAY_SECONDS, ONE_DAY_SECONDS)),
        );
        map.push((Value::Text("unique".to_string()), Value::Bool(true)));
        let index = Index::try_from_value_map(
            map.as_slice(),
            IndexGrammarAdmissions {
                ranked: false,
                time_range: true,
                integer_range: true,
                terminal: false,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: false,
                no_locking_resolution: false,
            },
        )
        .expect("should parse");
        assert!(index.unique, "the unique flag must survive parsing");
        let transform = index.time_range.expect("time_range should be set");
        assert_eq!(transform.source, "$createdAt");
        assert_eq!(
            transform.overlap_factor(),
            1,
            "range == step is what makes the index a partition"
        );
    }

    #[test]
    fn time_range_rejects_unique_when_windows_overlap() {
        // range = 3 * step: each document is indexed under three bucket keys
        // at once, so there is no single slot for uniqueness to guard.
        let mut map = index_value_map(
            "$createdAt",
            Some(("$createdAt", 3 * ONE_DAY_SECONDS, ONE_DAY_SECONDS)),
        );
        map.push((Value::Text("unique".to_string()), Value::Bool(true)));
        let err = Index::try_from_value_map(
            map.as_slice(),
            IndexGrammarAdmissions {
                ranked: false,
                time_range: true,
                integer_range: true,
                terminal: false,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: false,
                no_locking_resolution: false,
            },
        )
        .unwrap_err();
        match err {
            DataContractError::InvalidContractStructure(message) => {
                assert!(
                    message.contains("unique") && message.contains("non-overlapping"),
                    "expected the overlapping-windows rejection, got: {message}"
                );
            }
            other => panic!("expected InvalidContractStructure, got: {other:?}"),
        }
    }

    #[test]
    fn time_range_rejects_unique_on_a_mutable_timestamp_source() {
        // `$updatedAt` moves the document to a new bucket on every revision;
        // uniqueness validation only sees the new timestamp, so it could never
        // tell which bucket the document is vacating.
        let mut map = index_value_map(
            "$updatedAt",
            Some(("$updatedAt", ONE_DAY_SECONDS, ONE_DAY_SECONDS)),
        );
        map.push((Value::Text("unique".to_string()), Value::Bool(true)));
        let err = Index::try_from_value_map(
            map.as_slice(),
            IndexGrammarAdmissions {
                ranked: false,
                time_range: true,
                integer_range: true,
                terminal: false,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: false,
                no_locking_resolution: false,
            },
        )
        .unwrap_err();
        match err {
            DataContractError::InvalidContractStructure(message) => {
                assert!(
                    message.contains("$createdAt"),
                    "expected the immutable-source requirement, got: {message}"
                );
            }
            other => panic!("expected InvalidContractStructure, got: {other:?}"),
        }
        // The same shape without `unique` is fine — the restriction is about
        // uniqueness, not about bucketing `$updatedAt`.
        let map = index_value_map(
            "$updatedAt",
            Some(("$updatedAt", ONE_DAY_SECONDS, ONE_DAY_SECONDS)),
        );
        Index::try_from_value_map(
            map.as_slice(),
            IndexGrammarAdmissions {
                ranked: false,
                time_range: true,
                integer_range: true,
                terminal: false,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: false,
                no_locking_resolution: false,
            },
        )
        .expect("a non-unique $updatedAt bucketing stays legal");
    }

    #[test]
    fn time_range_is_not_part_of_the_pre_v3_grammar() {
        // Without the meta-schema-v3 grammar admission, `timeRange` falls
        // through to the unknown-key arm — exactly how a pre-PV14 node
        // rejected it.
        let map = index_value_map("$createdAt", Some(("$createdAt", 21_600, 7_200)));
        let err = Index::try_from(map.as_slice()).unwrap_err();
        assert!(matches!(err, DataContractError::ValueWrongType(_)));
        let err = Index::try_from_value_map(
            map.as_slice(),
            IndexGrammarAdmissions {
                ranked: true,
                time_range: false,
                integer_range: false,
                terminal: false,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: true,
                no_locking_resolution: false,
            },
        )
        .unwrap_err();
        assert!(matches!(err, DataContractError::ValueWrongType(_)));
    }

    // -----------------------------------------------------------------------
    // ContestedIndexResolution tests
    // -----------------------------------------------------------------------

    #[test]
    fn test_contested_index_resolution_try_from_valid() {
        let res = ContestedIndexResolution::try_from(0u8).unwrap();
        assert_eq!(res, ContestedIndexResolution::MasternodeVote);
    }

    #[test]
    fn test_contested_index_resolution_try_from_no_locking() {
        let res = ContestedIndexResolution::try_from(1u8).unwrap();
        assert_eq!(res, ContestedIndexResolution::MasternodeVoteNoLocking);
    }

    #[test]
    fn test_contested_index_resolution_try_from_invalid() {
        let res = ContestedIndexResolution::try_from(2u8);
        assert!(res.is_err());
    }

    #[test]
    fn test_contested_index_resolution_try_from_255() {
        let res = ContestedIndexResolution::try_from(255u8);
        assert!(res.is_err());
    }

    // -----------------------------------------------------------------------
    // LazyRegex tests
    // -----------------------------------------------------------------------

    #[test]
    fn test_lazy_regex_match() {
        let lr = LazyRegex::new("^[a-z]+$".to_string());
        assert!(lr.is_match("hello"));
        assert!(!lr.is_match("Hello"));
        assert!(!lr.is_match("123"));
    }

    /// A pattern that does not compile matches nothing, rather than panicking, as it would in
    /// a client that parsed a contract holding one without validation.
    #[test]
    fn should_match_nothing_with_a_pattern_that_does_not_compile() {
        let lr = LazyRegex::new("(".to_string());
        assert!(!lr.is_match("("));
        assert!(!lr.is_match(""));
        let field_match = ContestedIndexFieldMatch::Regex(LazyRegex::new("(".to_string()));
        assert!(!field_match.matches(&Value::Text("(".to_string())));
    }

    #[test]
    fn test_lazy_regex_as_str() {
        let lr = LazyRegex::new("test_pattern".to_string());
        assert_eq!(lr.as_str(), "test_pattern");
    }

    // -----------------------------------------------------------------------
    // ContestedIndexFieldMatch tests
    // -----------------------------------------------------------------------

    #[test]
    fn test_contested_index_field_match_regex_matches() {
        let m = ContestedIndexFieldMatch::Regex(LazyRegex::new("^dash".to_string()));
        assert!(m.matches(&Value::Text("dashname".to_string())));
        assert!(!m.matches(&Value::Text("notdash".to_string())));
    }

    #[test]
    fn test_contested_index_field_match_regex_non_string() {
        let m = ContestedIndexFieldMatch::Regex(LazyRegex::new(".*".to_string()));
        assert!(!m.matches(&Value::U64(42)));
    }

    #[test]
    fn test_contested_index_field_match_positive_integer_matches() {
        let m = ContestedIndexFieldMatch::PositiveIntegerMatch(42);
        assert!(m.matches(&Value::U64(42)));
        assert!(!m.matches(&Value::U64(43)));
    }

    #[test]
    fn test_contested_index_field_match_positive_integer_non_integer() {
        let m = ContestedIndexFieldMatch::PositiveIntegerMatch(42);
        assert!(!m.matches(&Value::Text("42".to_string())));
    }

    // -----------------------------------------------------------------------
    // ContestedIndexFieldMatch ordering tests
    // -----------------------------------------------------------------------

    #[test]
    fn test_contested_index_field_match_ord_integers() {
        let a = ContestedIndexFieldMatch::PositiveIntegerMatch(10);
        let b = ContestedIndexFieldMatch::PositiveIntegerMatch(20);
        assert!(a < b);
    }

    #[test]
    fn test_contested_index_field_match_ord_regex_vs_integer() {
        let regex = ContestedIndexFieldMatch::Regex(LazyRegex::new("abc".to_string()));
        let integer = ContestedIndexFieldMatch::PositiveIntegerMatch(10);
        assert!(regex < integer);
        assert!(integer > regex);
    }

    #[test]
    fn test_contested_index_field_match_ord_regex_vs_regex() {
        let short = ContestedIndexFieldMatch::Regex(LazyRegex::new("a".to_string()));
        let long = ContestedIndexFieldMatch::Regex(LazyRegex::new("abc".to_string()));
        assert!(short < long);
    }

    // -----------------------------------------------------------------------
    // ContestedIndexFieldMatch equality tests
    // -----------------------------------------------------------------------

    #[test]
    fn test_contested_index_field_match_eq_regex() {
        let a = ContestedIndexFieldMatch::Regex(LazyRegex::new("^test$".to_string()));
        let b = ContestedIndexFieldMatch::Regex(LazyRegex::new("^test$".to_string()));
        assert_eq!(a, b);
    }

    #[test]
    fn test_contested_index_field_match_eq_different_regex() {
        let a = ContestedIndexFieldMatch::Regex(LazyRegex::new("^a$".to_string()));
        let b = ContestedIndexFieldMatch::Regex(LazyRegex::new("^b$".to_string()));
        assert_ne!(a, b);
    }

    #[test]
    fn test_contested_index_field_match_eq_integer() {
        let a = ContestedIndexFieldMatch::PositiveIntegerMatch(42);
        let b = ContestedIndexFieldMatch::PositiveIntegerMatch(42);
        assert_eq!(a, b);
    }

    #[test]
    fn test_contested_index_field_match_eq_different_types() {
        let regex = ContestedIndexFieldMatch::Regex(LazyRegex::new("42".to_string()));
        let integer = ContestedIndexFieldMatch::PositiveIntegerMatch(42);
        assert_ne!(regex, integer);
    }

    // -----------------------------------------------------------------------
    // ContestedIndexFieldMatch clone tests
    // -----------------------------------------------------------------------

    #[test]
    fn test_contested_index_field_match_clone_regex() {
        let original = ContestedIndexFieldMatch::Regex(LazyRegex::new("^test$".to_string()));
        let cloned = original.clone();
        assert_eq!(original, cloned);
    }

    #[test]
    fn test_contested_index_field_match_clone_integer() {
        let original = ContestedIndexFieldMatch::PositiveIntegerMatch(100);
        let cloned = original.clone();
        assert_eq!(original, cloned);
    }

    // -----------------------------------------------------------------------
    // ContestedIndexInformation default tests
    // -----------------------------------------------------------------------

    #[test]
    fn test_contested_index_information_default() {
        let info = ContestedIndexInformation::default();
        assert!(info.field_matches.is_empty());
        assert_eq!(info.resolution, ContestedIndexResolution::MasternodeVote);
    }

    // -----------------------------------------------------------------------
    // Index::objects_are_conflicting tests
    // -----------------------------------------------------------------------

    #[test]
    fn test_objects_are_conflicting_non_unique_always_false() {
        let index = make_index("idx", vec![("name", true)], false);
        let obj1: ValueMap = vec![(
            Value::Text("name".to_string()),
            Value::Text("Sam".to_string()),
        )];
        let obj2: ValueMap = vec![(
            Value::Text("name".to_string()),
            Value::Text("Sam".to_string()),
        )];
        assert!(!index.objects_are_conflicting(&obj1, &obj2));
    }

    #[test]
    fn test_objects_are_conflicting_unique_same_values() {
        let index = make_index("idx", vec![("name", true)], true);
        let obj1: ValueMap = vec![(
            Value::Text("name".to_string()),
            Value::Text("Sam".to_string()),
        )];
        let obj2: ValueMap = vec![(
            Value::Text("name".to_string()),
            Value::Text("Sam".to_string()),
        )];
        assert!(index.objects_are_conflicting(&obj1, &obj2));
    }

    #[test]
    fn test_objects_are_conflicting_unique_different_values() {
        let index = make_index("idx", vec![("name", true)], true);
        let obj1: ValueMap = vec![(
            Value::Text("name".to_string()),
            Value::Text("Sam".to_string()),
        )];
        let obj2: ValueMap = vec![(
            Value::Text("name".to_string()),
            Value::Text("Alice".to_string()),
        )];
        assert!(!index.objects_are_conflicting(&obj1, &obj2));
    }

    /// A daily unique grid (`range == step`, the only shape a unique
    /// time-range index may take): the bucketed property occupies its
    /// bucket-start slot, so conflict follows the bucket, not the raw
    /// timestamp.
    fn make_unique_daily_index() -> Index {
        let mut index = make_index("idx", vec![("$createdAt", true), ("author", true)], true);
        index.time_range = Some(TimeRangeTransform {
            source: "$createdAt".to_string(),
            range_seconds: 86_400,
            step_seconds: 86_400,
            phase_seconds: 0,
            ttl_seconds: None,
        });
        index
    }

    fn created_at_author(timestamp_ms: u64, author: &str) -> ValueMap {
        vec![
            (
                Value::Text("$createdAt".to_string()),
                Value::U64(timestamp_ms),
            ),
            (
                Value::Text("author".to_string()),
                Value::Text(author.to_string()),
            ),
        ]
    }

    const DAY_MS: u64 = 86_400_000;

    #[test]
    fn test_objects_are_conflicting_time_range_same_bucket() {
        let index = make_unique_daily_index();
        // different timestamps, same daily bucket, same suffix → same slot
        let obj1 = created_at_author(3 * DAY_MS + 1_000, "sam");
        let obj2 = created_at_author(3 * DAY_MS + 2_000, "sam");
        assert!(index.objects_are_conflicting(&obj1, &obj2));
    }

    #[test]
    fn test_objects_are_conflicting_time_range_adjacent_buckets() {
        let index = make_unique_daily_index();
        // last ms of day 3 vs first ms of day 4: adjacent slots, no conflict
        let obj1 = created_at_author(4 * DAY_MS - 1, "sam");
        let obj2 = created_at_author(4 * DAY_MS, "sam");
        assert!(!index.objects_are_conflicting(&obj1, &obj2));
    }

    #[test]
    fn test_objects_are_conflicting_time_range_same_bucket_different_suffix() {
        let index = make_unique_daily_index();
        let obj1 = created_at_author(3 * DAY_MS + 1_000, "sam");
        let obj2 = created_at_author(3 * DAY_MS + 2_000, "alice");
        assert!(!index.objects_are_conflicting(&obj1, &obj2));
    }

    #[test]
    fn test_objects_are_conflicting_time_range_epoch_sliver_never_conflicts() {
        let mut index = make_unique_daily_index();
        // a one-hour phase leaves timestamps below the anchor with no
        // index entries at all — no slot exists to share, even for
        // identical timestamps
        if let Some(transform) = index.time_range.as_mut() {
            transform.phase_seconds = 3_600;
        }
        let obj1 = created_at_author(1_000, "sam");
        let obj2 = created_at_author(1_000, "sam");
        assert!(!index.objects_are_conflicting(&obj1, &obj2));
    }

    #[test]
    fn test_objects_are_conflicting_one_missing_property() {
        let index = make_index("idx", vec![("name", true)], true);
        let obj1: ValueMap = vec![(
            Value::Text("name".to_string()),
            Value::Text("Sam".to_string()),
        )];
        let obj2: ValueMap = vec![];
        assert!(!index.objects_are_conflicting(&obj1, &obj2));
    }

    #[test]
    fn test_objects_are_conflicting_multi_property() {
        let index = make_index("idx", vec![("name", true), ("age", true)], true);
        let obj1: ValueMap = vec![
            (
                Value::Text("name".to_string()),
                Value::Text("Sam".to_string()),
            ),
            (Value::Text("age".to_string()), Value::U64(30)),
        ];
        let obj2: ValueMap = vec![
            (
                Value::Text("name".to_string()),
                Value::Text("Sam".to_string()),
            ),
            (Value::Text("age".to_string()), Value::U64(30)),
        ];
        assert!(index.objects_are_conflicting(&obj1, &obj2));

        let obj3: ValueMap = vec![
            (
                Value::Text("name".to_string()),
                Value::Text("Sam".to_string()),
            ),
            (Value::Text("age".to_string()), Value::U64(25)),
        ];
        assert!(!index.objects_are_conflicting(&obj1, &obj3));
    }

    // -----------------------------------------------------------------------
    // Index::property_names() tests
    // -----------------------------------------------------------------------

    #[test]
    fn should_compare_whole_paths_when_checking_index_shape() {
        let mut index = make_index(
            "byCity",
            vec![("billing.city", true), ("shipping.city", true)],
            false,
        );
        assert_eq!(index.repeated_property(), None);
        index
            .properties
            .push(make_index_property("billing.city", true));
        assert_eq!(index.repeated_property(), Some("billing.city"));
    }

    #[test]
    fn test_property_names() {
        let index = make_index("idx", vec![("name", true), ("age", false)], false);
        let names = index.property_names();
        assert_eq!(names, vec!["name".to_string(), "age".to_string()]);
    }

    // -----------------------------------------------------------------------
    // Index::extract_values() tests
    // -----------------------------------------------------------------------

    #[test]
    fn test_extract_values_with_matching_data() {
        let index = make_index("idx", vec![("name", true), ("age", true)], false);
        let mut data = BTreeMap::new();
        data.insert("name".to_string(), Value::Text("Sam".to_string()));
        data.insert("age".to_string(), Value::U64(30));
        let values = index.extract_values(&data);
        assert_eq!(values.len(), 2);
        assert_eq!(values[0], Value::Text("Sam".to_string()));
        assert_eq!(values[1], Value::U64(30));
    }

    #[test]
    fn test_extract_values_with_missing_data() {
        let index = make_index("idx", vec![("name", true), ("age", true)], false);
        let mut data = BTreeMap::new();
        data.insert("name".to_string(), Value::Text("Sam".to_string()));
        let values = index.extract_values(&data);
        assert_eq!(values.len(), 2);
        assert_eq!(values[0], Value::Text("Sam".to_string()));
        assert_eq!(values[1], Value::Null); // missing key returns Null
    }

    // -----------------------------------------------------------------------
    // Index::matches() tests
    // -----------------------------------------------------------------------

    #[test]
    fn test_matches_exact_match() {
        let index = make_index("idx", vec![("name", true), ("age", true)], false);
        let result = index.matches(&["name", "age"], None, &[]);
        assert_eq!(result, Some(0));
    }

    #[test]
    fn test_matches_partial_match() {
        let index = make_index("idx", vec![("name", true), ("age", true)], false);
        let result = index.matches(&["name"], None, &[]);
        assert_eq!(result, Some(1));
    }

    #[test]
    fn test_matches_no_match() {
        let index = make_index("idx", vec![("name", true), ("age", true)], false);
        let result = index.matches(&["email"], None, &[]);
        assert_eq!(result, None);
    }

    #[test]
    fn test_matches_with_order_by() {
        let index = make_index("idx", vec![("name", true), ("age", true)], false);
        // Matching on "name" with order_by "age": d starts at 2, one match decrements to 1
        let result = index.matches(&["name"], None, &["age"]);
        assert_eq!(result, Some(1));
    }

    #[test]
    fn test_matches_in_field_last_property() {
        let index = make_index("idx", vec![("name", true), ("age", true)], false);
        let result = index.matches(&["name"], Some("age"), &[]);
        assert_eq!(result, Some(1));
    }

    #[test]
    fn test_matches_in_field_before_last() {
        let index = make_index("idx", vec![("name", true), ("age", true)], false);
        let result = index.matches(&["age"], Some("name"), &[]);
        assert_eq!(result, Some(1));
    }

    #[test]
    fn test_matches_in_field_not_matching() {
        let index = make_index("idx", vec![("name", true), ("age", true)], false);
        let result = index.matches(&["name"], Some("email"), &[]);
        assert_eq!(result, None);
    }

    #[test]
    fn test_matches_accepts_gapped_binding_frozen_v0_semantics() {
        // The frozen v0 rule is positionless set membership: binding only
        // the LAST property of [name, age] still matches with difference
        // 1, even though the positional lowering cannot represent the
        // gap. On-chain replay for protocol versions <= 13 depends on
        // this staying true.
        let index = make_index("idx", vec![("name", true), ("age", true)], false);
        assert_eq!(index.matches(&["age"], None, &[]), Some(1));
    }

    // -----------------------------------------------------------------------
    // Index::matches_contiguous() tests (protocol version 14+)
    // -----------------------------------------------------------------------

    #[test]
    fn test_matches_contiguous_agrees_with_v0_on_contiguous_shapes() {
        let index = make_index(
            "idx",
            vec![("name", true), ("age", true), ("city", true)],
            false,
        );
        // Full equality cover.
        assert_eq!(
            index.matches_contiguous(&["name", "age", "city"], None, None, &[]),
            Some(0)
        );
        // Equality prefix with trailing unused properties.
        assert_eq!(
            index.matches_contiguous(&["name"], None, None, &[]),
            Some(2)
        );
        assert_eq!(
            index.matches_contiguous(&["name", "age"], None, None, &[]),
            Some(1)
        );
        // Equality prefix + adjacent order-by.
        assert_eq!(
            index.matches_contiguous(&["name"], None, None, &["age"]),
            Some(1)
        );
        // Equality fields given in any order still cover the prefix.
        assert_eq!(
            index.matches_contiguous(&["age", "name"], None, None, &[]),
            Some(1)
        );
    }

    #[test]
    fn test_matches_contiguous_rejects_gapped_equality() {
        let index = make_index(
            "idx",
            vec![("name", true), ("age", true), ("city", true)],
            false,
        );
        // Last property alone.
        assert_eq!(index.matches_contiguous(&["city"], None, None, &[]), None);
        // Middle property alone.
        assert_eq!(index.matches_contiguous(&["age"], None, None, &[]), None);
        // First and last, hole in the middle.
        assert_eq!(
            index.matches_contiguous(&["name", "city"], None, None, &[]),
            None
        );
    }

    #[test]
    fn test_matches_contiguous_rejects_role_permutation() {
        // name == ? AND city == ? AND age > ? names exactly {name, age,
        // city}, but the range fills the equality hole: the lowering
        // would key city's equality at age's level. Role-aware matching
        // must reject it even though the flat set covers the index.
        let index = make_index(
            "idx",
            vec![("name", true), ("age", true), ("city", true)],
            false,
        );
        assert_eq!(
            index.matches_contiguous(&["name", "city"], Some("age"), None, &["age", "city"]),
            None
        );
        // The well-formed variant of the same flat set passes.
        assert_eq!(
            index.matches_contiguous(&["name", "age"], Some("city"), None, &["city"]),
            Some(0)
        );
    }

    #[test]
    fn test_matches_contiguous_range_and_in_adjacency() {
        let index = make_index(
            "idx",
            vec![("name", true), ("age", true), ("city", true)],
            false,
        );
        // Range immediately after the equality prefix.
        assert_eq!(
            index.matches_contiguous(&["name"], Some("age"), None, &["age"]),
            Some(1)
        );
        // Range skipping over the unbound middle property.
        assert_eq!(
            index.matches_contiguous(&["name"], Some("city"), None, &["city"]),
            None
        );
        // In immediately after the equality prefix (before-last position).
        assert_eq!(
            index.matches_contiguous(&["name"], None, Some("age"), &[]),
            Some(1)
        );
        // In on the last property with the middle property unbound.
        assert_eq!(
            index.matches_contiguous(&["name"], None, Some("city"), &[]),
            None
        );
        // Range + in filling the two positions after the prefix, in
        // either index order.
        assert_eq!(
            index.matches_contiguous(&["name"], Some("age"), Some("city"), &["age", "city"]),
            Some(0)
        );
        assert_eq!(
            index.matches_contiguous(&["name"], Some("city"), Some("age"), &["age", "city"]),
            Some(0)
        );
    }

    #[test]
    fn test_matches_contiguous_rejects_order_by_gap() {
        // An order-by-only field beyond an unbound property claims an
        // ordering the leftover walk does not deliver.
        let index = make_index(
            "idx",
            vec![("name", true), ("age", true), ("city", true)],
            false,
        );
        assert_eq!(
            index.matches_contiguous(&["name"], None, None, &["city"]),
            None
        );
        // Ordering by the property right after the prefix is fine, and
        // may continue into deeper properties.
        assert_eq!(
            index.matches_contiguous(&["name"], None, None, &["age", "city"]),
            Some(0)
        );
    }

    /// A composite terminal's components share one member key, so an
    /// ordering over them is admissible only in declared order.
    #[test]
    fn test_matches_including_terminal_contiguous_composite_order() {
        let mut index = make_index("idx", vec![("hashtag", true)], false);
        index.terminal = Some(vec!["post".to_string(), "owner".to_string()]);

        assert_eq!(
            index.matches_including_terminal_contiguous(
                &["hashtag"],
                None,
                None,
                &["post", "owner"]
            ),
            Some((0, true)),
            "declared order is admissible"
        );
        assert_eq!(
            index.matches_including_terminal_contiguous(
                &["hashtag", "post"],
                None,
                None,
                &["owner"]
            ),
            Some((0, true)),
            "a later component alone is admissible"
        );
        assert_eq!(
            index.matches_including_terminal_contiguous(
                &["hashtag"],
                None,
                None,
                &["owner", "post"]
            ),
            None,
            "a reversed run cannot be served by any member-key walk"
        );
        assert_eq!(
            index.matches_including_terminal(&["hashtag"], None, &["owner", "post"]),
            None,
            "the non-contiguous matcher refuses the same run"
        );
    }

    #[test]
    fn test_matches_including_terminal_contiguous() {
        let mut index = make_index("idx", vec![("hashtag", true), ("post", true)], false);
        index.terminal = Some(vec!["owner".to_string()]);

        // Fully determined prefix + terminal equality.
        assert_eq!(
            index.matches_including_terminal_contiguous(
                &["hashtag", "post", "owner"],
                None,
                None,
                &[]
            ),
            Some((0, true))
        );
        // Prefix-only cover leaves the terminal unused and costs nothing.
        assert_eq!(
            index.matches_including_terminal_contiguous(&["hashtag", "post"], None, None, &[]),
            Some((0, false))
        );
        // An `in` on the terminal strips to a pure prefix match.
        assert_eq!(
            index.matches_including_terminal_contiguous(
                &["hashtag", "post"],
                None,
                Some("owner"),
                &[]
            ),
            Some((0, true))
        );
        // Ordering by the terminal is only admissible as the deepest
        // (last) order-by entry.
        assert_eq!(
            index.matches_including_terminal_contiguous(
                &["hashtag"],
                None,
                None,
                &["post", "owner"]
            ),
            Some((0, true))
        );
        assert_eq!(
            index.matches_including_terminal_contiguous(
                &["hashtag"],
                None,
                None,
                &["owner", "post"]
            ),
            None
        );
        // A gapped prefix is rejected even when the terminal is bound.
        assert_eq!(
            index.matches_including_terminal_contiguous(&["post", "owner"], None, None, &[]),
            None
        );
    }

    // -----------------------------------------------------------------------
    // IndexProperty::try_from tests
    // -----------------------------------------------------------------------

    #[test]
    fn test_index_property_try_from_asc() {
        let mut map = BTreeMap::new();
        map.insert("name".to_string(), "asc".to_string());
        let prop = IndexProperty::try_from(map).unwrap();
        assert_eq!(prop.name, "name");
        assert!(prop.ascending);
    }

    #[test]
    fn test_index_property_try_from_desc() {
        let mut map = BTreeMap::new();
        map.insert("age".to_string(), "desc".to_string());
        let prop = IndexProperty::try_from(map).unwrap();
        assert_eq!(prop.name, "age");
        assert!(!prop.ascending);
    }

    #[test]
    fn test_index_property_try_from_empty_map_error() {
        let map: BTreeMap<String, String> = BTreeMap::new();
        let result = IndexProperty::try_from(map);
        assert!(result.is_err());
    }

    #[test]
    fn test_index_property_try_from_multiple_entries_error() {
        let mut map = BTreeMap::new();
        map.insert("name".to_string(), "asc".to_string());
        map.insert("age".to_string(), "desc".to_string());
        let result = IndexProperty::try_from(map);
        assert!(result.is_err());
    }

    #[test]
    fn test_index_property_try_from_invalid_sort_order_error() {
        let mut map = BTreeMap::new();
        map.insert("name".to_string(), "random".to_string());
        let result = IndexProperty::try_from(map);
        assert!(result.is_err());
    }

    // -----------------------------------------------------------------------
    // IndexProperty::from_platform_value() tests
    // -----------------------------------------------------------------------

    #[test]
    fn test_index_property_from_platform_value_asc() {
        let map = vec![(
            Value::Text("fieldName".to_string()),
            Value::Text("asc".to_string()),
        )];
        let prop = IndexProperty::from_platform_value(&map).unwrap();
        assert_eq!(prop.name, "fieldName");
        assert!(prop.ascending);
    }

    #[test]
    fn test_index_property_from_platform_value_desc() {
        let map = vec![(
            Value::Text("fieldName".to_string()),
            Value::Text("desc".to_string()),
        )];
        let prop = IndexProperty::from_platform_value(&map).unwrap();
        assert_eq!(prop.name, "fieldName");
        assert!(!prop.ascending);
    }

    #[test]
    fn test_index_property_from_platform_value_bad_key_type() {
        let map = vec![(Value::U64(42), Value::Text("asc".to_string()))];
        let result = IndexProperty::from_platform_value(&map);
        assert!(result.is_err());
    }

    #[test]
    fn test_index_property_from_platform_value_bad_value_type() {
        let map = vec![(Value::Text("field".to_string()), Value::U64(1))];
        let result = IndexProperty::from_platform_value(&map);
        assert!(result.is_err());
    }

    #[test]
    fn test_index_property_from_platform_value_empty_map_returns_err() {
        // An empty index property object `{}` must not panic with an
        // out-of-bounds index. This is reachable in check_tx, where the
        // document meta-schema (minProperties: 1) is not enforced.
        let result = IndexProperty::from_platform_value(&[]);
        assert!(matches!(
            result,
            Err(DataContractError::InvalidContractStructure(_))
        ));
    }

    #[test]
    fn test_index_property_from_platform_value_multiple_entries_returns_err() {
        // More than one key/value violates the meta-schema `maxProperties: 1`,
        // which is also skipped in check_tx.
        let map = vec![
            (Value::Text("a".to_string()), Value::Text("asc".to_string())),
            (Value::Text("b".to_string()), Value::Text("asc".to_string())),
        ];
        let result = IndexProperty::from_platform_value(&map);
        assert!(matches!(
            result,
            Err(DataContractError::InvalidContractStructure(_))
        ));
    }

    // -----------------------------------------------------------------------
    // Index TryFrom<&[(Value, Value)]> tests
    // -----------------------------------------------------------------------

    #[test]
    fn test_index_try_from_basic() {
        let index_map: Vec<(Value, Value)> = vec![
            (
                Value::Text("name".to_string()),
                Value::Text("test_index".to_string()),
            ),
            (Value::Text("unique".to_string()), Value::Bool(true)),
            (
                Value::Text("nullSearchable".to_string()),
                Value::Bool(false),
            ),
            (
                Value::Text("properties".to_string()),
                Value::Array(vec![Value::Map(vec![(
                    Value::Text("fieldA".to_string()),
                    Value::Text("asc".to_string()),
                )])]),
            ),
        ];
        let index = Index::try_from(index_map.as_slice()).unwrap();
        assert_eq!(index.name, "test_index");
        assert!(index.unique);
        assert!(!index.null_searchable);
        assert_eq!(index.properties.len(), 1);
        assert_eq!(index.properties[0].name, "fieldA");
        assert!(index.properties[0].ascending);
        assert!(index.contested_index.is_none());
    }

    #[test]
    fn test_index_try_from_without_name_derives_deterministic_name() {
        let index_map: Vec<(Value, Value)> = vec![(
            Value::Text("properties".to_string()),
            Value::Array(vec![Value::Map(vec![(
                Value::Text("fieldA".to_string()),
                Value::Text("asc".to_string()),
            )])]),
        )];
        let index = Index::try_from(index_map.as_slice()).unwrap();
        assert_eq!(index.name, "fieldA_asc");

        // Parsing the same definition again must produce the same name
        let again = Index::try_from(index_map.as_slice()).unwrap();
        assert_eq!(again.name, index.name);
    }

    #[test]
    fn test_index_try_from_without_name_multi_property_directions() {
        let index_map: Vec<(Value, Value)> = vec![(
            Value::Text("properties".to_string()),
            Value::Array(vec![
                Value::Map(vec![(
                    Value::Text("ownerId".to_string()),
                    Value::Text("asc".to_string()),
                )]),
                Value::Map(vec![(
                    Value::Text("createdAt".to_string()),
                    Value::Text("desc".to_string()),
                )]),
            ]),
        )];
        let index = Index::try_from(index_map.as_slice()).unwrap();
        assert_eq!(index.name, "ownerId_asc|createdAt_desc");
    }

    #[test]
    fn test_index_try_from_without_name_empty_properties_falls_back() {
        let index_map: Vec<(Value, Value)> =
            vec![(Value::Text("properties".to_string()), Value::Array(vec![]))];
        let index = Index::try_from(index_map.as_slice()).unwrap();
        assert_eq!(index.name, "index");
    }

    #[test]
    fn test_index_try_from_derived_names_distinct_for_distinct_definitions() {
        // A single property literally named "a_asc_b" (desc) must not derive
        // the same name as a compound index over "a" (asc) + "b" (desc):
        // the `|` joiner cannot appear in a validated property path.
        let single: Vec<(Value, Value)> = vec![(
            Value::Text("properties".to_string()),
            Value::Array(vec![Value::Map(vec![(
                Value::Text("a_asc_b".to_string()),
                Value::Text("desc".to_string()),
            )])]),
        )];
        let compound: Vec<(Value, Value)> = vec![(
            Value::Text("properties".to_string()),
            Value::Array(vec![
                Value::Map(vec![(
                    Value::Text("a".to_string()),
                    Value::Text("asc".to_string()),
                )]),
                Value::Map(vec![(
                    Value::Text("b".to_string()),
                    Value::Text("desc".to_string()),
                )]),
            ]),
        )];
        let single_index = Index::try_from(single.as_slice()).unwrap();
        let compound_index = Index::try_from(compound.as_slice()).unwrap();
        assert_eq!(single_index.name, "a_asc_b_desc");
        assert_eq!(compound_index.name, "a_asc|b_desc");
        assert_ne!(single_index.name, compound_index.name);
    }

    #[test]
    fn test_index_try_from_default_null_searchable_true() {
        let index_map: Vec<(Value, Value)> = vec![(
            Value::Text("properties".to_string()),
            Value::Array(vec![Value::Map(vec![(
                Value::Text("fieldA".to_string()),
                Value::Text("asc".to_string()),
            )])]),
        )];
        let index = Index::try_from(index_map.as_slice()).unwrap();
        assert!(index.null_searchable); // default is true
    }

    #[test]
    fn test_index_try_from_unknown_key_error() {
        let index_map: Vec<(Value, Value)> =
            vec![(Value::Text("unknownKey".to_string()), Value::Bool(true))];
        let result = Index::try_from(index_map.as_slice());
        assert!(result.is_err());
    }

    #[test]
    fn test_index_try_from_summable_string_sets_property() {
        let index_map: Vec<(Value, Value)> = vec![
            (
                Value::Text("properties".to_string()),
                Value::Array(vec![Value::Map(vec![(
                    Value::Text("recipient".to_string()),
                    Value::Text("asc".to_string()),
                )])]),
            ),
            (
                Value::Text("summable".to_string()),
                Value::Text("amount".to_string()),
            ),
        ];
        let index = Index::try_from(index_map.as_slice()).expect("valid index parses");
        assert_eq!(index.summable.as_deref(), Some("amount"));
        assert!(!index.range_summable);
    }

    #[test]
    fn test_index_try_from_summable_null_treated_as_none() {
        let index_map: Vec<(Value, Value)> = vec![
            (
                Value::Text("properties".to_string()),
                Value::Array(vec![Value::Map(vec![(
                    Value::Text("recipient".to_string()),
                    Value::Text("asc".to_string()),
                )])]),
            ),
            (Value::Text("summable".to_string()), Value::Null),
        ];
        let index = Index::try_from(index_map.as_slice()).expect("null summable parses");
        assert_eq!(index.summable, None);
    }

    #[test]
    fn test_index_try_from_summable_empty_string_rejected() {
        // Empty `summable: ""` is a contract bug — must reject at parse
        // time, not silently store `Some("")` and fail later in the
        // index picker.
        let index_map: Vec<(Value, Value)> = vec![
            (
                Value::Text("properties".to_string()),
                Value::Array(vec![Value::Map(vec![(
                    Value::Text("recipient".to_string()),
                    Value::Text("asc".to_string()),
                )])]),
            ),
            (
                Value::Text("summable".to_string()),
                Value::Text(String::new()),
            ),
        ];
        let result = Index::try_from(index_map.as_slice());
        assert!(result.is_err(), "empty summable string must error");
        let msg = format!("{:?}", result.unwrap_err());
        assert!(
            msg.contains("non-empty"),
            "error must reference the non-empty requirement; got: {msg}"
        );
    }

    #[test]
    fn test_index_try_from_summable_non_string_rejected() {
        let index_map: Vec<(Value, Value)> = vec![
            (
                Value::Text("properties".to_string()),
                Value::Array(vec![Value::Map(vec![(
                    Value::Text("recipient".to_string()),
                    Value::Text("asc".to_string()),
                )])]),
            ),
            (Value::Text("summable".to_string()), Value::Bool(true)),
        ];
        let result = Index::try_from(index_map.as_slice());
        assert!(result.is_err(), "non-string/non-null summable must error");
    }

    /// Canonical shorthand `{averageable: "x", rangeAverageable: true}`
    /// (no explicit `countable`) must succeed and desugar to all four
    /// underlying flags. Regression test for an inversion in the
    /// promotion logic where `range_averageable: true` blocked the
    /// silent-promote path and forced the explicit-contradiction path,
    /// rejecting the canonical shape.
    #[test]
    fn test_index_try_from_averageable_with_range_averageable_promotes_all_flags() {
        let index_map: Vec<(Value, Value)> = vec![
            (
                Value::Text("properties".to_string()),
                Value::Array(vec![Value::Map(vec![(
                    Value::Text("score".to_string()),
                    Value::Text("asc".to_string()),
                )])]),
            ),
            (
                Value::Text("averageable".to_string()),
                Value::Text("score".to_string()),
            ),
            (
                Value::Text("rangeAverageable".to_string()),
                Value::Bool(true),
            ),
        ];
        let index = Index::try_from(index_map.as_slice()).expect("canonical shorthand parses");
        assert!(
            index.countable.is_countable(),
            "averageable promotes countable"
        );
        assert_eq!(index.summable.as_deref(), Some("score"));
        assert!(
            index.range_countable,
            "rangeAverageable promotes range_countable"
        );
        assert!(
            index.range_summable,
            "rangeAverageable promotes range_summable"
        );
    }

    /// `averageable` + explicit `countable: "notCountable"` is a direct
    /// contradiction: the author wrote both "yes, averageable (which
    /// implies countable)" and "no, not countable" in the same index.
    /// Must reject. Regression test for the inversion that silently
    /// promoted the explicit `notCountable` to `Countable`.
    #[test]
    fn test_index_try_from_averageable_with_explicit_not_countable_rejected() {
        let index_map: Vec<(Value, Value)> = vec![
            (
                Value::Text("properties".to_string()),
                Value::Array(vec![Value::Map(vec![(
                    Value::Text("score".to_string()),
                    Value::Text("asc".to_string()),
                )])]),
            ),
            (
                Value::Text("averageable".to_string()),
                Value::Text("score".to_string()),
            ),
            (
                Value::Text("countable".to_string()),
                Value::Text("notCountable".to_string()),
            ),
        ];
        let result = Index::try_from(index_map.as_slice());
        assert!(
            result.is_err(),
            "averageable + explicit notCountable must be rejected"
        );
        let msg = format!("{:?}", result.unwrap_err());
        assert!(
            msg.contains("averageable") && msg.contains("countable"),
            "error must reference both averageable and countable; got {msg}"
        );
    }

    /// `averageable` alone (the simplest shorthand) must silently
    /// promote `countable` (and set `summable`) without requiring the
    /// author to also write `countable: "countable"`.
    #[test]
    fn test_index_try_from_averageable_alone_silently_promotes_countable() {
        let index_map: Vec<(Value, Value)> = vec![
            (
                Value::Text("properties".to_string()),
                Value::Array(vec![Value::Map(vec![(
                    Value::Text("score".to_string()),
                    Value::Text("asc".to_string()),
                )])]),
            ),
            (
                Value::Text("averageable".to_string()),
                Value::Text("score".to_string()),
            ),
        ];
        let index = Index::try_from(index_map.as_slice()).expect("averageable alone parses");
        assert!(index.countable.is_countable());
        assert_eq!(index.summable.as_deref(), Some("score"));
        assert!(!index.range_countable);
        assert!(!index.range_summable);
    }

    /// `rangeAverageable: true` + explicit `rangeCountable: false` is a
    /// direct contradiction: rangeAverageable is shorthand for both
    /// range axes opting in, but the author explicitly said "no range
    /// count". Must reject rather than silently flip.
    #[test]
    fn test_index_try_from_range_averageable_with_explicit_range_countable_false_rejected() {
        let index_map: Vec<(Value, Value)> = vec![
            (
                Value::Text("properties".to_string()),
                Value::Array(vec![Value::Map(vec![(
                    Value::Text("score".to_string()),
                    Value::Text("asc".to_string()),
                )])]),
            ),
            (
                Value::Text("averageable".to_string()),
                Value::Text("score".to_string()),
            ),
            (
                Value::Text("rangeAverageable".to_string()),
                Value::Bool(true),
            ),
            (
                Value::Text("rangeCountable".to_string()),
                Value::Bool(false),
            ),
        ];
        let result = Index::try_from(index_map.as_slice());
        assert!(
            result.is_err(),
            "rangeAverageable + explicit rangeCountable: false must reject"
        );
        let msg = format!("{:?}", result.unwrap_err());
        assert!(
            msg.contains("rangeAverageable") && msg.contains("rangeCountable: false"),
            "error must reference both flags; got {msg}"
        );
    }

    /// Symmetric case: `rangeAverageable: true` + explicit
    /// `rangeSummable: false` must also reject.
    #[test]
    fn test_index_try_from_range_averageable_with_explicit_range_summable_false_rejected() {
        let index_map: Vec<(Value, Value)> = vec![
            (
                Value::Text("properties".to_string()),
                Value::Array(vec![Value::Map(vec![(
                    Value::Text("score".to_string()),
                    Value::Text("asc".to_string()),
                )])]),
            ),
            (
                Value::Text("averageable".to_string()),
                Value::Text("score".to_string()),
            ),
            (
                Value::Text("rangeAverageable".to_string()),
                Value::Bool(true),
            ),
            (Value::Text("rangeSummable".to_string()), Value::Bool(false)),
        ];
        let result = Index::try_from(index_map.as_slice());
        assert!(
            result.is_err(),
            "rangeAverageable + explicit rangeSummable: false must reject"
        );
        let msg = format!("{:?}", result.unwrap_err());
        assert!(
            msg.contains("rangeAverageable") && msg.contains("rangeSummable: false"),
            "error must reference both flags; got {msg}"
        );
    }

    /// `rangeAverageable: true` + redundant explicit `rangeCountable:
    /// true` (and / or `rangeSummable: true`) is fine — the author
    /// agreed with what averageable promotes, no contradiction.
    #[test]
    fn test_index_try_from_range_averageable_with_explicit_range_countable_true_ok() {
        let index_map: Vec<(Value, Value)> = vec![
            (
                Value::Text("properties".to_string()),
                Value::Array(vec![Value::Map(vec![(
                    Value::Text("score".to_string()),
                    Value::Text("asc".to_string()),
                )])]),
            ),
            (
                Value::Text("averageable".to_string()),
                Value::Text("score".to_string()),
            ),
            (
                Value::Text("rangeAverageable".to_string()),
                Value::Bool(true),
            ),
            (Value::Text("rangeCountable".to_string()), Value::Bool(true)),
            (Value::Text("rangeSummable".to_string()), Value::Bool(true)),
        ];
        let index = Index::try_from(index_map.as_slice())
            .expect("rangeAverageable + redundant explicit true must parse");
        assert!(index.range_countable);
        assert!(index.range_summable);
        assert!(index.countable.is_countable());
        assert_eq!(index.summable.as_deref(), Some("score"));
    }

    // -----------------------------------------------------------------------
    // Ranked aggregate index tests (meta-schema v3 / PV14 grammar)
    // -----------------------------------------------------------------------

    /// Helper: an index map on `score` with the supplied extra entries.
    /// `properties` is always `[{score: asc}]` so the terminator — the level
    /// the ranking axes attach to — is unambiguous.
    fn ranked_index_map(extra: Vec<(&str, Value)>) -> Vec<(Value, Value)> {
        let mut map: Vec<(Value, Value)> = vec![(
            Value::Text("properties".to_string()),
            Value::Array(vec![Value::Map(vec![(
                Value::Text("score".to_string()),
                Value::Text("asc".to_string()),
            )])]),
        )];
        map.extend(
            extra
                .into_iter()
                .map(|(k, v)| (Value::Text(k.to_string()), v)),
        );
        map
    }

    /// All three ranking keywords parse as booleans on top of a fully
    /// range-averageable index.
    #[test]
    fn test_index_try_from_all_three_ranked_keywords_parse() {
        let index_map = ranked_index_map(vec![
            ("averageable", Value::Text("score".to_string())),
            ("rangeAverageable", Value::Bool(true)),
            ("rankedCountable", Value::Bool(true)),
            ("rankedSummable", Value::Bool(true)),
            ("rankedAverageable", Value::Bool(true)),
        ]);
        let index = Index::try_from_value_map(
            index_map.as_slice(),
            IndexGrammarAdmissions {
                ranked: true,
                time_range: true,
                integer_range: true,
                terminal: true,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: true,
                no_locking_resolution: false,
            },
        )
        .expect("all three ranked keywords must parse when the grammar allows them");
        assert!(index.ranked_countable);
        assert!(index.ranked_summable);
        assert!(index.ranked_averageable);
        // The underlying range axes are still what the sugar desugared into.
        assert!(index.range_countable);
        assert!(index.range_summable);
    }

    /// Omitting the ranking keywords leaves all three axes off — the parser's
    /// default matches the `serde(default)` on the struct fields.
    #[test]
    fn test_index_try_from_ranked_flags_default_false() {
        let index_map = ranked_index_map(vec![
            ("averageable", Value::Text("score".to_string())),
            ("rangeAverageable", Value::Bool(true)),
        ]);
        let index = Index::try_from_value_map(
            index_map.as_slice(),
            IndexGrammarAdmissions {
                ranked: true,
                time_range: true,
                integer_range: true,
                terminal: true,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: true,
                no_locking_resolution: false,
            },
        )
        .expect("index without ranked keywords must parse");
        assert!(!index.ranked_countable);
        assert!(!index.ranked_summable);
        assert!(!index.ranked_averageable);
    }

    /// Ranked flags on compound indexes are accepted with per-prefix
    /// semantics: the ranking axes attach to the terminal property-name
    /// level, one ordered secondary per prefix value. The flag-dependency
    /// rules (`ranked*` requires the matching `range*`) apply exactly as
    /// on single-property indexes; the one structurally impossible shape
    /// (a countable/summable index terminating at the compound's full
    /// leading prefix) is a cross-index condition rejected where all the
    /// document type's indexes are known — see
    /// `validate_no_ranked_prefix_overlap` in `try_from_schema::common`.
    #[test]
    fn test_index_try_from_ranked_on_compound_index_accepted() {
        let mut index_map = ranked_index_map(vec![
            ("averageable", Value::Text("score".to_string())),
            ("rangeAverageable", Value::Bool(true)),
            ("rankedAverageable", Value::Bool(true)),
        ]);
        // Turn the single-property fixture into a compound [region, score].
        index_map[0].1 = Value::Array(vec![
            Value::Map(vec![(
                Value::Text("region".to_string()),
                Value::Text("asc".to_string()),
            )]),
            Value::Map(vec![(
                Value::Text("score".to_string()),
                Value::Text("asc".to_string()),
            )]),
        ]);
        let index = Index::try_from_value_map(
            index_map.as_slice(),
            IndexGrammarAdmissions {
                ranked: true,
                time_range: true,
                integer_range: true,
                terminal: true,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: true,
                no_locking_resolution: false,
            },
        )
        .expect("ranked flags on a compound index must be accepted");
        assert!(index.ranked_averageable);
        assert_eq!(index.properties.len(), 2);
        assert_eq!(index.properties[1].name, "score");
    }

    /// The `ranked* requires range*` dependency is enforced on compound
    /// indexes exactly as on single-property ones.
    #[test]
    fn test_index_try_from_compound_ranked_without_range_flags_rejected() {
        let mut index_map = ranked_index_map(vec![("rankedCountable", Value::Bool(true))]);
        index_map[0].1 = Value::Array(vec![
            Value::Map(vec![(
                Value::Text("region".to_string()),
                Value::Text("asc".to_string()),
            )]),
            Value::Map(vec![(
                Value::Text("score".to_string()),
                Value::Text("asc".to_string()),
            )]),
        ]);
        let result = Index::try_from_value_map(
            index_map.as_slice(),
            IndexGrammarAdmissions {
                ranked: true,
                time_range: true,
                integer_range: true,
                terminal: true,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: true,
                no_locking_resolution: false,
            },
        );
        assert!(
            result.is_err(),
            "rankedCountable without rangeCountable must be rejected on a compound index too"
        );
        let msg = format!("{:?}", result.unwrap_err());
        assert!(
            msg.contains("rankedCountable") && msg.contains("rangeCountable"),
            "error must name both flags; got {msg}"
        );
    }

    /// Ranking is meaningless on a unique index: every group holds at most
    /// one document, so ranked flags there are an authoring mistake and are
    /// rejected rather than silently laying out an indexed tree.
    #[test]
    fn test_index_try_from_ranked_on_unique_index_rejected() {
        let index_map = ranked_index_map(vec![
            ("unique", Value::Bool(true)),
            ("averageable", Value::Text("score".to_string())),
            ("rangeAverageable", Value::Bool(true)),
            ("rankedAverageable", Value::Bool(true)),
        ]);
        let result = Index::try_from_value_map(
            index_map.as_slice(),
            IndexGrammarAdmissions {
                ranked: true,
                time_range: true,
                integer_range: true,
                terminal: true,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: true,
                no_locking_resolution: false,
            },
        );
        assert!(
            result.is_err(),
            "ranked flags on a unique index must be rejected"
        );
        let msg = format!("{:?}", result.unwrap_err());
        assert!(
            msg.contains("unique"),
            "error must explain the unique-index restriction; got {msg}"
        );
    }

    /// A ranking axis needs the matching range axis: the ordered secondary is
    /// built from the per-group aggregate only the range layout maintains.
    #[test]
    fn test_index_try_from_ranked_countable_without_range_countable_rejected() {
        // `countable` alone (no `rangeCountable`) is not enough.
        let index_map = ranked_index_map(vec![
            ("countable", Value::Text("countable".to_string())),
            ("rankedCountable", Value::Bool(true)),
        ]);
        let result = Index::try_from_value_map(
            index_map.as_slice(),
            IndexGrammarAdmissions {
                ranked: true,
                time_range: true,
                integer_range: true,
                terminal: true,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: true,
                no_locking_resolution: false,
            },
        );
        assert!(
            result.is_err(),
            "rankedCountable without rangeCountable must be rejected"
        );
        let msg = format!("{:?}", result.unwrap_err());
        assert!(
            msg.contains("rankedCountable") && msg.contains("rangeCountable"),
            "error must name both flags; got {msg}"
        );
    }

    #[test]
    fn test_index_try_from_ranked_summable_without_range_summable_rejected() {
        let index_map = ranked_index_map(vec![
            ("summable", Value::Text("score".to_string())),
            ("rankedSummable", Value::Bool(true)),
        ]);
        let result = Index::try_from_value_map(
            index_map.as_slice(),
            IndexGrammarAdmissions {
                ranked: true,
                time_range: true,
                integer_range: true,
                terminal: true,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: true,
                no_locking_resolution: false,
            },
        );
        assert!(
            result.is_err(),
            "rankedSummable without rangeSummable must be rejected"
        );
        let msg = format!("{:?}", result.unwrap_err());
        assert!(
            msg.contains("rankedSummable") && msg.contains("rangeSummable"),
            "error must name both flags; got {msg}"
        );
    }

    /// `rankedAverageable` needs BOTH range axes. Only the count half here.
    #[test]
    fn test_index_try_from_ranked_averageable_without_range_summable_rejected() {
        let index_map = ranked_index_map(vec![
            ("countable", Value::Text("countable".to_string())),
            ("rangeCountable", Value::Bool(true)),
            ("rankedAverageable", Value::Bool(true)),
        ]);
        let result = Index::try_from_value_map(
            index_map.as_slice(),
            IndexGrammarAdmissions {
                ranked: true,
                time_range: true,
                integer_range: true,
                terminal: true,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: true,
                no_locking_resolution: false,
            },
        );
        assert!(
            result.is_err(),
            "rankedAverageable with only the count range axis must be rejected"
        );
        let msg = format!("{:?}", result.unwrap_err());
        assert!(
            msg.contains("rankedAverageable"),
            "error must name rankedAverageable; got {msg}"
        );
    }

    /// Only the sum half — symmetric rejection.
    #[test]
    fn test_index_try_from_ranked_averageable_without_range_countable_rejected() {
        let index_map = ranked_index_map(vec![
            ("summable", Value::Text("score".to_string())),
            ("rangeSummable", Value::Bool(true)),
            ("rankedAverageable", Value::Bool(true)),
        ]);
        let result = Index::try_from_value_map(
            index_map.as_slice(),
            IndexGrammarAdmissions {
                ranked: true,
                time_range: true,
                integer_range: true,
                terminal: true,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: true,
                no_locking_resolution: false,
            },
        );
        assert!(
            result.is_err(),
            "rankedAverageable with only the sum range axis must be rejected"
        );
        let msg = format!("{:?}", result.unwrap_err());
        assert!(
            msg.contains("rankedAverageable"),
            "error must name rankedAverageable; got {msg}"
        );
    }

    /// `rankedAverageable` accepted through the sugar form — `averageable` +
    /// `rangeAverageable` desugar into both range axes before the ranking
    /// checks run.
    #[test]
    fn test_index_try_from_ranked_averageable_with_sugar_form() {
        let index_map = ranked_index_map(vec![
            ("averageable", Value::Text("score".to_string())),
            ("rangeAverageable", Value::Bool(true)),
            ("rankedAverageable", Value::Bool(true)),
        ]);
        let index = Index::try_from_value_map(
            index_map.as_slice(),
            IndexGrammarAdmissions {
                ranked: true,
                time_range: true,
                integer_range: true,
                terminal: true,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: true,
                no_locking_resolution: false,
            },
        )
        .expect("rankedAverageable on the averageable sugar form must parse");
        assert!(index.ranked_averageable);
        assert!(index.countable.is_countable());
        assert_eq!(index.summable.as_deref(), Some("score"));
        assert!(index.range_countable);
        assert!(index.range_summable);
        // Ranking axes are independent: the Avg opt-in adds no other axis.
        assert!(
            !index.ranked_countable && !index.ranked_summable,
            "rankedAverageable must not imply rankedCountable / rankedSummable — each \
             ranking axis costs its own ordered secondary tree"
        );
    }

    /// Same acceptance through the explicit longhand — `countable`, `summable`
    /// and both range flags spelled out, no sugar keyword anywhere. The
    /// structural rule is stated in terms of the resolved range axes, so both
    /// spellings pass.
    #[test]
    fn test_index_try_from_ranked_averageable_with_explicit_longhand_form() {
        let index_map = ranked_index_map(vec![
            ("countable", Value::Text("countable".to_string())),
            ("summable", Value::Text("score".to_string())),
            ("rangeCountable", Value::Bool(true)),
            ("rangeSummable", Value::Bool(true)),
            ("rankedAverageable", Value::Bool(true)),
        ]);
        let index = Index::try_from_value_map(
            index_map.as_slice(),
            IndexGrammarAdmissions {
                ranked: true,
                time_range: true,
                integer_range: true,
                terminal: true,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: true,
                no_locking_resolution: false,
            },
        )
        .expect("rankedAverageable on the explicit longhand form must parse");
        assert!(index.ranked_averageable);
        assert!(index.range_countable);
        assert!(index.range_summable);
        assert!(!index.ranked_countable);
        assert!(!index.ranked_summable);
    }

    /// The keywords only accept booleans.
    #[test]
    fn test_index_try_from_ranked_non_boolean_rejected() {
        for key in ["rankedCountable", "rankedSummable", "rankedAverageable"] {
            let index_map = ranked_index_map(vec![
                ("averageable", Value::Text("score".to_string())),
                ("rangeAverageable", Value::Bool(true)),
                (key, Value::Text("yes".to_string())),
            ]);
            let result = Index::try_from_value_map(
                index_map.as_slice(),
                IndexGrammarAdmissions {
                    ranked: true,
                    time_range: true,
                    integer_range: true,
                    terminal: true,
                    preallocated: false,
                    outlives_delete: false,
                    skip_if_absent: false,
                    summable_off_count_index: false,
                    range_countable_implies_countable: true,
                    no_locking_resolution: false,
                },
            );
            assert!(result.is_err(), "{key} must reject a non-boolean value");
            let msg = format!("{:?}", result.unwrap_err());
            assert!(
                msg.contains(key) && msg.contains("boolean"),
                "error must name {key} and the boolean requirement; got {msg}"
            );
        }
    }

    /// With the pre-v3 grammar (`ranked_aggregates_allowed: false`, i.e.
    /// `document_type_schema < 3`) the ranked keywords are not keywords at
    /// all — they hit the unknown-property arm and produce exactly the error a
    /// node without this feature produces. This is the gate that stops a
    /// non-validating parse from smuggling a ranked index onto a pre-PV14 node.
    #[test]
    fn test_index_try_from_ranked_keys_rejected_when_grammar_disallows() {
        for key in ["rankedCountable", "rankedSummable", "rankedAverageable"] {
            for value in [Value::Bool(true), Value::Bool(false)] {
                let index_map = ranked_index_map(vec![
                    ("averageable", Value::Text("score".to_string())),
                    ("rangeAverageable", Value::Bool(true)),
                    (key, value.clone()),
                ]);
                let result = Index::try_from_value_map(
                    index_map.as_slice(),
                    IndexGrammarAdmissions {
                        ranked: false,
                        time_range: false,
                        integer_range: false,
                        terminal: false,
                        preallocated: false,
                        outlives_delete: false,
                        skip_if_absent: false,
                        summable_off_count_index: false,
                        range_countable_implies_countable: false,
                        no_locking_resolution: false,
                    },
                );
                assert!(
                    result.is_err(),
                    "{key}: {value:?} must be rejected when the ranked grammar is off"
                );
                let msg = format!("{:?}", result.unwrap_err());
                assert!(
                    msg.contains("unexpected property name"),
                    "pre-v3 rejection must be the unknown-key error (byte-identical to a \
                     node without the feature); got {msg}"
                );
            }
        }
    }

    /// The `TryFrom` impl is the pre-v3 surface, so it rejects ranked keys.
    #[test]
    fn test_index_try_from_trait_impl_rejects_ranked_keys() {
        let index_map = ranked_index_map(vec![
            ("averageable", Value::Text("score".to_string())),
            ("rangeAverageable", Value::Bool(true)),
            ("rankedCountable", Value::Bool(true)),
        ]);
        let result = Index::try_from(index_map.as_slice());
        assert!(
            result.is_err(),
            "TryFrom is the pre-meta-schema-v3 grammar and must reject ranked keys"
        );
    }

    /// Map fixture for a compound countable `[hashtag, postId]` index whose
    /// `rankedCountable` carries the given value — the shape the prefix-level
    /// (`{ "at": … }`) tests exercise.
    fn prefix_ranked_index_map(ranked_countable: Value) -> Vec<(Value, Value)> {
        vec![
            (
                Value::Text("properties".to_string()),
                Value::Array(vec![
                    Value::Map(vec![(
                        Value::Text("hashtag".to_string()),
                        Value::Text("asc".to_string()),
                    )]),
                    Value::Map(vec![(
                        Value::Text("postId".to_string()),
                        Value::Text("asc".to_string()),
                    )]),
                ]),
            ),
            (
                Value::Text("countable".to_string()),
                Value::Text("countable".to_string()),
            ),
            (Value::Text("rangeCountable".to_string()), Value::Bool(true)),
            (Value::Text("rankedCountable".to_string()), ranked_countable),
        ]
    }

    fn ranked_at(property: &str) -> Value {
        Value::Map(vec![(
            Value::Text("at".to_string()),
            Value::Text(property.to_string()),
        )])
    }

    fn v3_admissions() -> IndexGrammarAdmissions {
        IndexGrammarAdmissions {
            ranked: true,
            time_range: true,
            integer_range: true,
            terminal: true,
            preallocated: false,
            outlives_delete: false,
            skip_if_absent: false,
            summable_off_count_index: false,
            range_countable_implies_countable: true,
            no_locking_resolution: true,
        }
    }

    /// The object form naming a non-terminal property parses into
    /// `ranked_countable_at` with the boolean terminal axis off.
    #[test]
    fn test_index_try_from_ranked_countable_at_prefix_property_parses() {
        let index_map = prefix_ranked_index_map(ranked_at("hashtag"));
        let index = Index::try_from_value_map(index_map.as_slice(), v3_admissions())
            .expect("the prefix-level object form must parse");
        assert!(!index.ranked_countable);
        assert_eq!(index.ranked_countable_at, vec!["hashtag".to_string()]);
    }

    /// Naming the last property is the terminal form spelled longhand and
    /// canonicalizes to the boolean, so downstream code sees one spelling.
    #[test]
    fn test_index_try_from_ranked_countable_at_last_property_canonicalizes() {
        let index_map = prefix_ranked_index_map(ranked_at("postId"));
        let index = Index::try_from_value_map(index_map.as_slice(), v3_admissions())
            .expect("at naming the last property must parse as the terminal form");
        assert!(index.ranked_countable);
        assert_eq!(index.ranked_countable_at, Vec::<String>::new());
    }

    /// The array form naming both the prefix and the last property
    /// declares BOTH rankings: the terminal boolean turns on alongside
    /// the prefix level.
    #[test]
    fn test_index_try_from_ranked_countable_at_array_declares_both_levels() {
        let index_map = prefix_ranked_index_map(Value::Map(vec![(
            Value::Text("at".to_string()),
            Value::Array(vec![
                Value::Text("hashtag".to_string()),
                Value::Text("postId".to_string()),
            ]),
        )]));
        let index = Index::try_from_value_map(index_map.as_slice(), v3_admissions())
            .expect("the both-levels array form must parse");
        assert!(index.ranked_countable);
        assert_eq!(index.ranked_countable_at, vec!["hashtag".to_string()]);

        // Order in the array is irrelevant — each name resolves by its
        // index position.
        let index_map = prefix_ranked_index_map(Value::Map(vec![(
            Value::Text("at".to_string()),
            Value::Array(vec![
                Value::Text("postId".to_string()),
                Value::Text("hashtag".to_string()),
            ]),
        )]));
        let index = Index::try_from_value_map(index_map.as_slice(), v3_admissions())
            .expect("the reversed array must parse identically");
        assert!(index.ranked_countable);
        assert_eq!(index.ranked_countable_at, vec!["hashtag".to_string()]);

        // An array carrying only the last property is the terminal form.
        let index_map = prefix_ranked_index_map(Value::Map(vec![(
            Value::Text("at".to_string()),
            Value::Array(vec![Value::Text("postId".to_string())]),
        )]));
        let index = Index::try_from_value_map(index_map.as_slice(), v3_admissions())
            .expect("a terminal-only array must parse as the boolean form");
        assert!(index.ranked_countable);
        assert_eq!(index.ranked_countable_at, Vec::<String>::new());
    }

    /// A repeated `rankedCountable` key keeps its last spelling, as the
    /// meta-schema's JSON view does, whichever spelling comes first.
    #[test]
    fn should_keep_the_last_spelling_of_a_repeated_ranked_countable() {
        let mut index_map = prefix_ranked_index_map(ranked_at("hashtag"));
        index_map.push((
            Value::Text("rankedCountable".to_string()),
            Value::Bool(true),
        ));
        let index = Index::try_from_value_map(index_map.as_slice(), v3_admissions())
            .expect("the repeated key must parse");
        assert!(index.ranked_countable);
        assert!(
            index.ranked_countable_at.is_empty(),
            "the later boolean replaces the object form"
        );

        let mut index_map = prefix_ranked_index_map(Value::Bool(true));
        index_map.push((
            Value::Text("rankedCountable".to_string()),
            ranked_at("hashtag"),
        ));
        let index = Index::try_from_value_map(index_map.as_slice(), v3_admissions())
            .expect("the repeated key must parse");
        assert!(
            !index.ranked_countable,
            "the later object form replaces the boolean"
        );
        assert_eq!(index.ranked_countable_at, vec!["hashtag".to_string()]);
    }

    /// Array-form rejections: a duplicate name, more than one
    /// non-terminal level, an empty array, and a non-string element.
    #[test]
    fn test_index_try_from_ranked_countable_at_array_malformed_rejected() {
        let cases: Vec<(Value, &str)> = vec![
            (
                Value::Array(vec![
                    Value::Text("hashtag".to_string()),
                    Value::Text("hashtag".to_string()),
                ]),
                "duplicate name",
            ),
            (Value::Array(vec![]), "empty array"),
            (
                Value::Array(vec![Value::Text("hashtag".to_string()), Value::U64(1)]),
                "non-string element",
            ),
        ];
        for (at_value, label) in cases {
            let index_map = prefix_ranked_index_map(Value::Map(vec![(
                Value::Text("at".to_string()),
                at_value,
            )]));
            assert!(
                Index::try_from_value_map(index_map.as_slice(), v3_admissions()).is_err(),
                "{label} must be rejected"
            );
        }
    }

    /// Any subset of levels may be ranked: a fully ranked three-property
    /// index parses with every non-terminal level in `ranked_countable_at`
    /// (canonical index-property order, whatever the array spelled) and
    /// the terminal boolean on.
    #[test]
    fn test_index_try_from_ranked_countable_at_every_level() {
        let three_properties = Value::Array(vec![
            Value::Map(vec![(
                Value::Text("hashtag".to_string()),
                Value::Text("asc".to_string()),
            )]),
            Value::Map(vec![(
                Value::Text("region".to_string()),
                Value::Text("asc".to_string()),
            )]),
            Value::Map(vec![(
                Value::Text("postId".to_string()),
                Value::Text("asc".to_string()),
            )]),
        ]);

        // All three levels, spelled deepest-first to exercise the
        // canonical reordering.
        let mut index_map = prefix_ranked_index_map(Value::Map(vec![(
            Value::Text("at".to_string()),
            Value::Array(vec![
                Value::Text("postId".to_string()),
                Value::Text("region".to_string()),
                Value::Text("hashtag".to_string()),
            ]),
        )]));
        index_map[0].1 = three_properties.clone();
        let index = Index::try_from_value_map(index_map.as_slice(), v3_admissions())
            .expect("a fully ranked index must parse");
        assert!(index.ranked_countable);
        assert_eq!(
            index.ranked_countable_at,
            vec!["hashtag".to_string(), "region".to_string()],
            "non-terminal levels must come out in index-property order"
        );

        // Two non-terminal levels without the terminal.
        let mut index_map = prefix_ranked_index_map(Value::Map(vec![(
            Value::Text("at".to_string()),
            Value::Array(vec![
                Value::Text("hashtag".to_string()),
                Value::Text("region".to_string()),
            ]),
        )]));
        index_map[0].1 = three_properties;
        let index = Index::try_from_value_map(index_map.as_slice(), v3_admissions())
            .expect("two prefix levels must parse");
        assert!(!index.ranked_countable);
        assert_eq!(
            index.ranked_countable_at,
            vec!["hashtag".to_string(), "region".to_string()]
        );
    }

    /// `at` must name one of the index's properties.
    #[test]
    fn test_index_try_from_ranked_countable_at_unknown_property_rejected() {
        let index_map = prefix_ranked_index_map(ranked_at("author"));
        let result = Index::try_from_value_map(index_map.as_slice(), v3_admissions());
        let msg = format!(
            "{:?}",
            result.expect_err("unknown at property must be rejected")
        );
        assert!(
            msg.contains("rankedCountable.at") && msg.contains("author"),
            "error must name the field and the dangling property; got {msg}"
        );
    }

    /// Malformed object forms: empty `at`, missing `at`, an unknown field,
    /// a non-string `at`, and a value that is neither bool nor map.
    #[test]
    fn test_index_try_from_ranked_countable_malformed_object_forms_rejected() {
        let cases: Vec<(Value, &str)> = vec![
            (ranked_at(""), "empty at"),
            (Value::Map(vec![]), "missing at"),
            (
                Value::Map(vec![
                    (
                        Value::Text("at".to_string()),
                        Value::Text("hashtag".to_string()),
                    ),
                    (
                        Value::Text("axis".to_string()),
                        Value::Text("count".to_string()),
                    ),
                ]),
                "unknown field",
            ),
            (
                Value::Map(vec![(Value::Text("at".to_string()), Value::U64(1))]),
                "non-string at",
            ),
            (Value::Text("hashtag".to_string()), "bare string value"),
        ];
        for (value, label) in cases {
            let index_map = prefix_ranked_index_map(value);
            assert!(
                Index::try_from_value_map(index_map.as_slice(), v3_admissions()).is_err(),
                "{label} must be rejected"
            );
        }
    }

    /// The prefix form shares the terminal form's `rangeCountable`
    /// prerequisite: the count-propagation chain is built from the
    /// range-count layout.
    #[test]
    fn test_index_try_from_ranked_countable_at_without_range_countable_rejected() {
        let mut index_map = prefix_ranked_index_map(ranked_at("hashtag"));
        index_map.retain(|(key, _)| {
            key.as_text() != Some("rangeCountable") && key.as_text() != Some("countable")
        });
        let result = Index::try_from_value_map(index_map.as_slice(), v3_admissions());
        let msg = format!(
            "{:?}",
            result.expect_err("prefix form without rangeCountable must be rejected")
        );
        assert!(
            msg.contains("rangeCountable"),
            "error must state the prerequisite; got {msg}"
        );
    }

    /// The prefix form cannot be combined with a sum-bearing ranking axis:
    /// the count-propagation chain cannot carry one.
    #[test]
    fn test_index_try_from_ranked_countable_at_with_sum_axis_rejected() {
        let mut index_map = prefix_ranked_index_map(ranked_at("hashtag"));
        index_map.push((
            Value::Text("summable".to_string()),
            Value::Text("score".to_string()),
        ));
        index_map.push((Value::Text("rangeSummable".to_string()), Value::Bool(true)));
        index_map.push((Value::Text("rankedSummable".to_string()), Value::Bool(true)));
        let result = Index::try_from_value_map(index_map.as_slice(), v3_admissions());
        let msg = format!(
            "{:?}",
            result.expect_err("prefix form combined with rankedSummable must be rejected")
        );
        assert!(
            msg.contains("rankedSummable"),
            "error must name the conflicting axis; got {msg}"
        );
    }

    /// The prefix form is rejected on unique indexes and with
    /// `nullSearchable: false`, exactly like the boolean axes.
    #[test]
    fn test_index_try_from_ranked_countable_at_unique_and_null_searchable_rejected() {
        for (key, value, expectation) in [
            ("unique", Value::Bool(true), "unique"),
            ("nullSearchable", Value::Bool(false), "nullSearchable"),
        ] {
            let mut index_map = prefix_ranked_index_map(ranked_at("hashtag"));
            index_map.push((Value::Text(key.to_string()), value));
            assert!(
                Index::try_from_value_map(index_map.as_slice(), v3_admissions()).is_err(),
                "prefix form with {expectation} must be rejected"
            );
        }
    }

    /// A timeRange index rejects the prefix form exactly like the boolean
    /// axes: a bucketed document is stored once per containing bucket, so
    /// any ranked secondary would score it `overlap_factor` times.
    #[test]
    fn test_index_try_from_ranked_countable_at_on_time_range_index_rejected() {
        let mut index_map = prefix_ranked_index_map(ranked_at("$createdAt"));
        // Make the fixture a [$createdAt, postId] compound so `at` names the
        // bucketed leading property — ranking the windows themselves, the one
        // spelling still deferred.
        index_map[0].1 = Value::Array(vec![
            Value::Map(vec![(
                Value::Text("$createdAt".to_string()),
                Value::Text("asc".to_string()),
            )]),
            Value::Map(vec![(
                Value::Text("postId".to_string()),
                Value::Text("asc".to_string()),
            )]),
        ]);
        index_map.push((Value::Text("timeRange".to_string()), time_range_entry()));
        let result = Index::try_from_value_map(index_map.as_slice(), v3_admissions());
        let msg = format!(
            "{:?}",
            result.expect_err("at naming the bucketed source must be rejected")
        );
        assert!(
            msg.contains("bucketed source"),
            "error must state that the bucketed level itself cannot rank; got {msg}"
        );
    }

    /// `ttl` parses into the transform; a ttl below the window length is
    /// structurally rejected (a window still able to receive
    /// consensus-timestamped writes can never expire).
    #[test]
    fn test_index_try_from_time_range_ttl_parses_and_bounds_below() {
        let mut index_map = prefix_ranked_index_map(Value::Bool(true));
        index_map[0].1 = Value::Array(vec![
            Value::Map(vec![(
                Value::Text("$createdAt".to_string()),
                Value::Text("asc".to_string()),
            )]),
            Value::Map(vec![(
                Value::Text("postId".to_string()),
                Value::Text("asc".to_string()),
            )]),
        ]);
        index_map.push((
            Value::Text("timeRange".to_string()),
            Value::Map(vec![
                (
                    Value::Text("on".to_string()),
                    Value::Text("$createdAt".to_string()),
                ),
                (Value::Text("range".to_string()), Value::U64(21_600)),
                (Value::Text("step".to_string()), Value::U64(21_600)),
                (Value::Text("ttl".to_string()), Value::U64(86_400)),
            ]),
        ));
        let index = Index::try_from_value_map(index_map.as_slice(), v3_admissions())
            .expect("a ttl of at least the range parses");
        assert_eq!(
            index.time_range.expect("transform present").ttl_seconds,
            Some(86_400)
        );

        let mut index_map = prefix_ranked_index_map(Value::Bool(true));
        index_map[0].1 = Value::Array(vec![
            Value::Map(vec![(
                Value::Text("$createdAt".to_string()),
                Value::Text("asc".to_string()),
            )]),
            Value::Map(vec![(
                Value::Text("postId".to_string()),
                Value::Text("asc".to_string()),
            )]),
        ]);
        index_map.push((
            Value::Text("timeRange".to_string()),
            Value::Map(vec![
                (
                    Value::Text("on".to_string()),
                    Value::Text("$createdAt".to_string()),
                ),
                (Value::Text("range".to_string()), Value::U64(21_600)),
                (Value::Text("step".to_string()), Value::U64(21_600)),
                (Value::Text("ttl".to_string()), Value::U64(21_599)),
            ]),
        ));
        let msg = format!(
            "{:?}",
            Index::try_from_value_map(index_map.as_slice(), v3_admissions())
                .expect_err("a ttl below the window length must be rejected")
        );
        assert!(
            msg.contains("must be at least the window length"),
            "expected the lower-bound rejection, got {msg}"
        );
    }

    fn time_range_entry() -> Value {
        Value::Map(vec![
            (
                Value::Text("on".to_string()),
                Value::Text("$createdAt".to_string()),
            ),
            (Value::Text("range".to_string()), Value::U64(21_600)),
            (Value::Text("step".to_string()), Value::U64(7_200)),
        ])
    }

    /// Ranked levels BELOW the bucketed one are legal (any grid — overlap
    /// included): within one bucket's subtree a document appears once, so
    /// per-window rankings are exact. Both the at-form on a middle level
    /// and the canonicalized terminal form must parse.
    #[test]
    fn test_index_try_from_ranked_below_bucketed_level_parses() {
        // [$createdAt, hashtag, postId] with at: "hashtag" — per-window top
        // hashtags.
        let mut index_map = prefix_ranked_index_map(ranked_at("hashtag"));
        index_map[0].1 = Value::Array(vec![
            Value::Map(vec![(
                Value::Text("$createdAt".to_string()),
                Value::Text("asc".to_string()),
            )]),
            Value::Map(vec![(
                Value::Text("hashtag".to_string()),
                Value::Text("asc".to_string()),
            )]),
            Value::Map(vec![(
                Value::Text("postId".to_string()),
                Value::Text("asc".to_string()),
            )]),
        ]);
        index_map.push((Value::Text("timeRange".to_string()), time_range_entry()));
        let index = Index::try_from_value_map(index_map.as_slice(), v3_admissions())
            .expect("ranked below the bucketed level must parse");
        assert_eq!(index.ranked_countable_at, vec!["hashtag".to_string()]);
        assert!(index.time_range.is_some());

        // [$createdAt, postId] with the terminal boolean — per-window top
        // posts.
        let mut index_map = prefix_ranked_index_map(Value::Bool(true));
        index_map[0].1 = Value::Array(vec![
            Value::Map(vec![(
                Value::Text("$createdAt".to_string()),
                Value::Text("asc".to_string()),
            )]),
            Value::Map(vec![(
                Value::Text("postId".to_string()),
                Value::Text("asc".to_string()),
            )]),
        ]);
        index_map.push((Value::Text("timeRange".to_string()), time_range_entry()));
        let index = Index::try_from_value_map(index_map.as_slice(), v3_admissions())
            .expect("the terminal ranked form below a bucketed level must parse");
        assert!(index.ranked_countable);
        assert!(index.time_range.is_some());
    }

    /// On a single-property bucketed index the only level IS the bucketed
    /// one, so every ranked flag would rank the windows themselves — still
    /// deferred, rejected with its own message.
    #[test]
    fn test_index_try_from_single_property_time_range_ranked_rejected() {
        let mut index_map = prefix_ranked_index_map(Value::Bool(true));
        index_map[0].1 = Value::Array(vec![Value::Map(vec![(
            Value::Text("$createdAt".to_string()),
            Value::Text("asc".to_string()),
        )])]);
        index_map.push((Value::Text("timeRange".to_string()), time_range_entry()));
        let result = Index::try_from_value_map(index_map.as_slice(), v3_admissions());
        let msg = format!(
            "{:?}",
            result.expect_err("a single-property bucketed ranked index must be rejected")
        );
        assert!(
            msg.contains("single-property timeRange"),
            "error must name the single-property case; got {msg}"
        );
    }

    /// Below grammar generation 3 the object form is rejected through the
    /// unknown-key arm, byte-identical to a node without the feature.
    #[test]
    fn test_index_try_from_ranked_countable_at_rejected_when_grammar_disallows() {
        let index_map = prefix_ranked_index_map(ranked_at("hashtag"));
        let result = Index::try_from_value_map(
            index_map.as_slice(),
            IndexGrammarAdmissions {
                ranked: false,
                time_range: false,
                integer_range: false,
                terminal: false,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: false,
                no_locking_resolution: false,
            },
        );
        let msg = format!(
            "{:?}",
            result.expect_err("the object form must be rejected below generation 3")
        );
        assert!(
            msg.contains("unexpected property name"),
            "pre-v3 rejection must be the unknown-key error; got {msg}"
        );
    }

    /// The three range/ranked flag pairs that make a single-property index
    /// legally rankable, one per axis. Used by the `nullSearchable` tests so
    /// each axis is checked on its own rather than through the Avg superset.
    fn ranked_axis_fixtures() -> Vec<(&'static str, Vec<(&'static str, Value)>)> {
        vec![
            (
                "rankedCountable",
                vec![
                    ("countable", Value::Text("countable".to_string())),
                    ("rangeCountable", Value::Bool(true)),
                    ("rankedCountable", Value::Bool(true)),
                ],
            ),
            (
                "rankedSummable",
                vec![
                    ("summable", Value::Text("score".to_string())),
                    ("rangeSummable", Value::Bool(true)),
                    ("rankedSummable", Value::Bool(true)),
                ],
            ),
            (
                "rankedAverageable",
                vec![
                    ("averageable", Value::Text("score".to_string())),
                    ("rangeAverageable", Value::Bool(true)),
                    ("rankedAverageable", Value::Bool(true)),
                ],
            ),
        ]
    }

    /// `nullSearchable: false` next to any ranking axis is refused at parse
    /// time. The write path would still create the null group's value tree —
    /// that happens in the index walker, before the terminal handler decides
    /// to suppress the reference — so grovedb's secondary would carry a group
    /// with zero aggregates and no documents behind it, and an authenticated
    /// TOP/BOTTOM answer would include a group the index excludes.
    #[test]
    fn test_index_try_from_ranked_with_explicit_null_searchable_false_rejected() {
        for (axis, mut extra) in ranked_axis_fixtures() {
            extra.push(("nullSearchable", Value::Bool(false)));
            let index_map = ranked_index_map(extra);
            let result = Index::try_from_value_map(
                index_map.as_slice(),
                IndexGrammarAdmissions {
                    ranked: true,
                    time_range: true,
                    integer_range: true,
                    terminal: true,
                    preallocated: false,
                    outlives_delete: false,
                    skip_if_absent: false,
                    summable_off_count_index: false,
                    range_countable_implies_countable: true,
                    no_locking_resolution: false,
                },
            );
            assert!(
                result.is_err(),
                "{axis} with nullSearchable: false must be rejected"
            );
            let msg = format!("{:?}", result.unwrap_err());
            assert!(
                msg.contains("nullSearchable") && msg.contains("phantom"),
                "error must name nullSearchable and explain the phantom group; got {msg}"
            );
        }
    }

    /// Omitting the key leaves the default (`true`), which is the shape the
    /// rule permits: null documents get their real reference and form a
    /// legitimate rankable group.
    #[test]
    fn test_index_try_from_ranked_without_null_searchable_key_accepted() {
        for (axis, extra) in ranked_axis_fixtures() {
            let index_map = ranked_index_map(extra);
            let index = Index::try_from_value_map(
                index_map.as_slice(),
                IndexGrammarAdmissions {
                    ranked: true,
                    time_range: true,
                    integer_range: true,
                    terminal: true,
                    preallocated: false,
                    outlives_delete: false,
                    skip_if_absent: false,
                    summable_off_count_index: false,
                    range_countable_implies_countable: true,
                    no_locking_resolution: false,
                },
            )
            .unwrap_or_else(|e| panic!("{axis} with no nullSearchable key must parse: {e:?}"));
            assert!(
                index.null_searchable,
                "{axis}: the absent key must still default to true"
            );
        }
    }

    /// Spelling out the default explicitly is equally fine — the rule is
    /// about the resolved value, and `true` is the safe one.
    #[test]
    fn test_index_try_from_ranked_with_explicit_null_searchable_true_accepted() {
        for (axis, mut extra) in ranked_axis_fixtures() {
            extra.push(("nullSearchable", Value::Bool(true)));
            let index_map = ranked_index_map(extra);
            let index = Index::try_from_value_map(
                index_map.as_slice(),
                IndexGrammarAdmissions {
                    ranked: true,
                    time_range: true,
                    integer_range: true,
                    terminal: true,
                    preallocated: false,
                    outlives_delete: false,
                    skip_if_absent: false,
                    summable_off_count_index: false,
                    range_countable_implies_countable: true,
                    no_locking_resolution: false,
                },
            )
            .unwrap_or_else(|e| {
                panic!("{axis} with an explicit nullSearchable: true must parse: {e:?}")
            });
            assert!(index.null_searchable);
        }
    }

    /// The restriction is scoped to ranked indexes: `nullSearchable: false`
    /// on an index without a ranking axis keeps working exactly as before,
    /// including on the aggregating (range) layouts the ranking axes extend.
    #[test]
    fn test_index_try_from_non_ranked_with_null_searchable_false_still_accepted() {
        let plain = ranked_index_map(vec![("nullSearchable", Value::Bool(false))]);
        let index = Index::try_from_value_map(
            plain.as_slice(),
            IndexGrammarAdmissions {
                ranked: true,
                time_range: true,
                integer_range: true,
                terminal: true,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: true,
                no_locking_resolution: false,
            },
        )
        .expect("nullSearchable: false on a plain index must still parse");
        assert!(!index.null_searchable);

        let aggregating = ranked_index_map(vec![
            ("averageable", Value::Text("score".to_string())),
            ("rangeAverageable", Value::Bool(true)),
            ("nullSearchable", Value::Bool(false)),
        ]);
        let index = Index::try_from_value_map(
            aggregating.as_slice(),
            IndexGrammarAdmissions {
                ranked: true,
                time_range: true,
                integer_range: true,
                terminal: true,
                preallocated: false,
                outlives_delete: false,
                skip_if_absent: false,
                summable_off_count_index: false,
                range_countable_implies_countable: true,
                no_locking_resolution: false,
            },
        )
        .expect("nullSearchable: false on a range-averageable index must still parse");
        assert!(!index.null_searchable);
        assert!(!index.ranked_averageable);
    }

    #[test]
    fn test_index_try_from_contested_without_unique_error() {
        let index_map: Vec<(Value, Value)> = vec![
            (
                Value::Text("properties".to_string()),
                Value::Array(vec![Value::Map(vec![(
                    Value::Text("fieldA".to_string()),
                    Value::Text("asc".to_string()),
                )])]),
            ),
            (
                Value::Text("contested".to_string()),
                Value::Map(vec![(Value::Text("resolution".to_string()), Value::U64(0))]),
            ),
        ];
        let result = Index::try_from(index_map.as_slice());
        assert!(result.is_err()); // contest supported only for unique indexes
    }

    fn contested_unique_index_map(resolution: u64) -> Vec<(Value, Value)> {
        vec![
            (Value::Text("unique".to_string()), Value::Bool(true)),
            (
                Value::Text("properties".to_string()),
                Value::Array(vec![Value::Map(vec![(
                    Value::Text("fieldA".to_string()),
                    Value::Text("asc".to_string()),
                )])]),
            ),
            (
                Value::Text("contested".to_string()),
                Value::Map(vec![(
                    Value::Text("resolution".to_string()),
                    Value::U64(resolution),
                )]),
            ),
        ]
    }

    /// `"resolution": 1` is a generation-3 value: the grammar without the admission
    /// refuses it, generation 3 parses it as the masternode vote without locking.
    #[test]
    fn test_index_contested_resolution_no_locking_needs_the_admission() {
        let index_map = contested_unique_index_map(1);
        assert!(Index::try_from(index_map.as_slice()).is_err());
        let index = Index::try_from_value_map(index_map.as_slice(), v3_admissions())
            .expect("generation 3 admits the no-locking resolution");
        assert_eq!(
            index.contested_index.expect("contested").resolution,
            ContestedIndexResolution::MasternodeVoteNoLocking
        );
        let index =
            Index::try_from_value_map(contested_unique_index_map(0).as_slice(), v3_admissions())
                .expect("the masternode vote resolution parses in every generation");
        assert_eq!(
            index.contested_index.expect("contested").resolution,
            ContestedIndexResolution::MasternodeVote
        );
    }

    /// `"resolution": 2` is read by version 0 of
    /// `ContestedIndexResolution::try_from_schema_value` alone: protocol version 14, which
    /// parses the same generation 3, refuses it as the unknown resolution it was before,
    /// and protocol version 15 parses it as the vote among documents.
    #[test]
    fn test_index_contested_resolution_on_documents_is_read_from_protocol_version_15() {
        let index_map = contested_unique_index_map(2);
        let unknown = "contested index resolution unknown: 2";
        let version_14 = PlatformVersion::get(14).expect("protocol version 14");

        // The grammar on its own never reads it, whatever it admits
        for (parse, result) in [
            ("no admission", Index::try_from(index_map.as_slice())),
            (
                "generation 3",
                Index::try_from_value_map(index_map.as_slice(), v3_admissions()),
            ),
        ] {
            let error = result.expect_err(parse);
            assert!(
                matches!(&error, DataContractError::ValueWrongType(message) if message.contains(unknown)),
                "{parse}: {error:?}"
            );
        }
        // nor does a parse for protocol version 14, with the same refusal
        let error = Index::try_from_value_map_for_platform_version(
            index_map.as_slice(),
            v3_admissions(),
            version_14,
        )
        .expect_err("protocol version 14 does not read the vote among documents");
        assert!(format!("{error:?}").contains(unknown), "{error:?}");
        let error = ContestedIndexResolution::try_from_schema_value(2, version_14)
            .expect_err("protocol version 14 converts the value as it always did");
        assert!(error.to_string().contains(unknown), "{error}");

        let index = Index::try_from_value_map_for_platform_version(
            index_map.as_slice(),
            v3_admissions(),
            PlatformVersion::latest(),
        )
        .expect("protocol version 15 reads the vote among documents");
        let resolution = index.contested_index.expect("contested").resolution;
        assert_eq!(
            resolution,
            ContestedIndexResolution::MasternodeVoteOnDocuments
        );

        // The resolutions every version knows read the same at both, and one nobody knows
        // is refused at both
        for platform_version in [version_14, PlatformVersion::latest()] {
            for (value, expected) in [
                (0, ContestedIndexResolution::MasternodeVote),
                (1, ContestedIndexResolution::MasternodeVoteNoLocking),
            ] {
                assert_eq!(
                    ContestedIndexResolution::try_from_schema_value(value, platform_version)
                        .expect("a resolution every version knows"),
                    expected
                );
            }
            assert!(ContestedIndexResolution::try_from_schema_value(3, platform_version).is_err());
        }

        // A contender is named by its document under it, and by its owner under the others
        let owner_id = Identifier::from([1; 32]);
        let document_id = Identifier::from([2; 32]);
        assert_eq!(resolution.contender_id(owner_id, document_id), document_id);
        for resolution in [
            ContestedIndexResolution::MasternodeVote,
            ContestedIndexResolution::MasternodeVoteNoLocking,
        ] {
            assert!(!resolution.contenders_are_documents());
            assert_eq!(resolution.contender_id(owner_id, document_id), owner_id);
        }
        // The value itself converts as it always did: only the versioned method reads it
        assert!(ContestedIndexResolution::try_from(2u8).is_err());
    }

    /// A generation of the method this build does not have is refused as such, by the
    /// method and by the parse that calls it, before anything is read; every protocol
    /// version this build knows selects one it has.
    #[test]
    fn test_contested_resolution_method_refuses_a_version_it_does_not_have() {
        let mut unknown_generation = PlatformVersion::latest().clone();
        unknown_generation
            .dpp
            .contract_versions
            .document_type_versions
            .schema
            .parse_contested_documents_resolution = Some(1);
        let is_version_mismatch = |error: &ProtocolError| {
            matches!(
                error,
                ProtocolError::UnknownVersionMismatch {
                    known_versions,
                    received: 1,
                    ..
                } if known_versions == &vec![0]
            )
        };
        let error = ContestedIndexResolution::try_from_schema_value(0, &unknown_generation)
            .expect_err("an unknown generation reads nothing");
        assert!(is_version_mismatch(&error), "{error:?}");
        let error = Index::try_from_value_map_for_platform_version(
            contested_unique_index_map(0).as_slice(),
            v3_admissions(),
            &unknown_generation,
        )
        .expect_err("an unknown generation parses nothing");
        assert!(is_version_mismatch(&error), "{error:?}");

        for protocol_version in 1..=PlatformVersion::latest().protocol_version {
            let platform_version =
                PlatformVersion::get(protocol_version).expect("a known protocol version");
            assert!(
                ContestedIndexResolution::schema_value_reader(platform_version).is_ok(),
                "protocol version {protocol_version}"
            );
        }
    }

    #[test]
    fn test_index_try_from_contested_with_unique() {
        let index_map: Vec<(Value, Value)> = vec![
            (Value::Text("unique".to_string()), Value::Bool(true)),
            (
                Value::Text("properties".to_string()),
                Value::Array(vec![Value::Map(vec![(
                    Value::Text("fieldA".to_string()),
                    Value::Text("asc".to_string()),
                )])]),
            ),
            (
                Value::Text("contested".to_string()),
                Value::Map(vec![
                    (Value::Text("resolution".to_string()), Value::U64(0)),
                    (
                        Value::Text("fieldMatches".to_string()),
                        Value::Array(vec![Value::Map(vec![
                            (
                                Value::Text("field".to_string()),
                                Value::Text("normalizedLabel".to_string()),
                            ),
                            (
                                Value::Text("regexPattern".to_string()),
                                Value::Text("^[a-zA-Z]+$".to_string()),
                            ),
                        ])]),
                    ),
                ]),
            ),
        ];
        let index = Index::try_from(index_map.as_slice()).unwrap();
        assert!(index.unique);
        assert!(index.contested_index.is_some());
        let contested = index.contested_index.unwrap();
        assert_eq!(
            contested.resolution,
            ContestedIndexResolution::MasternodeVote
        );
        assert!(contested.field_matches.contains_key("normalizedLabel"));
    }

    // -----------------------------------------------------------------------
    // OrderBy tests
    // -----------------------------------------------------------------------

    #[test]
    fn test_order_by_partial_ord() {
        assert!(OrderBy::Asc < OrderBy::Desc);
    }

    // -----------------------------------------------------------------------
    // Additional objects_are_conflicting tests
    // -----------------------------------------------------------------------

    #[test]
    fn test_objects_are_conflicting_both_null_values_not_conflicting() {
        // If either property is null (missing) for either object, they should not conflict
        let index = make_index("idx", vec![("name", true), ("age", true)], true);
        // obj1 has name but not age, obj2 has name but not age
        let obj1: ValueMap = vec![(
            Value::Text("name".to_string()),
            Value::Text("Sam".to_string()),
        )];
        let obj2: ValueMap = vec![(
            Value::Text("name".to_string()),
            Value::Text("Sam".to_string()),
        )];
        // Even though "name" matches, "age" is missing in both, so no conflict
        assert!(!index.objects_are_conflicting(&obj1, &obj2));
    }

    #[test]
    fn test_objects_are_conflicting_unique_three_properties_all_match() {
        let index = make_index("idx", vec![("a", true), ("b", true), ("c", true)], true);
        let obj1: ValueMap = vec![
            (Value::Text("a".to_string()), Value::U64(1)),
            (Value::Text("b".to_string()), Value::U64(2)),
            (Value::Text("c".to_string()), Value::U64(3)),
        ];
        let obj2: ValueMap = vec![
            (Value::Text("a".to_string()), Value::U64(1)),
            (Value::Text("b".to_string()), Value::U64(2)),
            (Value::Text("c".to_string()), Value::U64(3)),
        ];
        assert!(index.objects_are_conflicting(&obj1, &obj2));
    }

    #[test]
    fn test_objects_are_conflicting_unique_three_properties_one_different() {
        let index = make_index("idx", vec![("a", true), ("b", true), ("c", true)], true);
        let obj1: ValueMap = vec![
            (Value::Text("a".to_string()), Value::U64(1)),
            (Value::Text("b".to_string()), Value::U64(2)),
            (Value::Text("c".to_string()), Value::U64(3)),
        ];
        let obj2: ValueMap = vec![
            (Value::Text("a".to_string()), Value::U64(1)),
            (Value::Text("b".to_string()), Value::U64(999)), // different
            (Value::Text("c".to_string()), Value::U64(3)),
        ];
        assert!(!index.objects_are_conflicting(&obj1, &obj2));
    }

    #[test]
    fn test_objects_are_conflicting_non_unique_same_values_still_false() {
        // Even with identical values, non-unique index should never conflict
        let index = make_index("idx", vec![("x", true), ("y", true)], false);
        let obj1: ValueMap = vec![
            (Value::Text("x".to_string()), Value::U64(1)),
            (Value::Text("y".to_string()), Value::U64(2)),
        ];
        let obj2: ValueMap = vec![
            (Value::Text("x".to_string()), Value::U64(1)),
            (Value::Text("y".to_string()), Value::U64(2)),
        ];
        assert!(!index.objects_are_conflicting(&obj1, &obj2));
    }

    #[test]
    fn test_objects_are_conflicting_first_obj_missing_property() {
        let index = make_index("idx", vec![("name", true)], true);
        let obj1: ValueMap = vec![];
        let obj2: ValueMap = vec![(
            Value::Text("name".to_string()),
            Value::Text("Sam".to_string()),
        )];
        assert!(!index.objects_are_conflicting(&obj1, &obj2));
    }

    // -----------------------------------------------------------------------
    // Additional ContestedIndexFieldMatch::matches() tests
    // -----------------------------------------------------------------------

    #[test]
    fn test_contested_index_field_match_regex_full_match() {
        let m = ContestedIndexFieldMatch::Regex(LazyRegex::new("^[0-9]{3}$".to_string()));
        assert!(m.matches(&Value::Text("123".to_string())));
        assert!(!m.matches(&Value::Text("1234".to_string())));
        assert!(!m.matches(&Value::Text("ab3".to_string())));
    }

    #[test]
    fn test_contested_index_field_match_regex_empty_string() {
        let m = ContestedIndexFieldMatch::Regex(LazyRegex::new("^$".to_string()));
        assert!(m.matches(&Value::Text("".to_string())));
        assert!(!m.matches(&Value::Text("x".to_string())));
    }

    #[test]
    fn test_contested_index_field_match_regex_null_value() {
        let m = ContestedIndexFieldMatch::Regex(LazyRegex::new(".*".to_string()));
        assert!(!m.matches(&Value::Null));
    }

    #[test]
    fn test_contested_index_field_match_regex_bool_value() {
        let m = ContestedIndexFieldMatch::Regex(LazyRegex::new("true".to_string()));
        assert!(!m.matches(&Value::Bool(true)));
    }

    #[test]
    fn test_contested_index_field_match_positive_integer_zero() {
        let m = ContestedIndexFieldMatch::PositiveIntegerMatch(0);
        assert!(m.matches(&Value::U64(0)));
        assert!(!m.matches(&Value::U64(1)));
    }

    #[test]
    fn test_contested_index_field_match_positive_integer_null_value() {
        let m = ContestedIndexFieldMatch::PositiveIntegerMatch(42);
        assert!(!m.matches(&Value::Null));
    }

    #[test]
    fn test_contested_index_field_match_positive_integer_bool_value() {
        let m = ContestedIndexFieldMatch::PositiveIntegerMatch(1);
        assert!(!m.matches(&Value::Bool(true)));
    }

    // -----------------------------------------------------------------------
    // Additional ContestedIndexFieldMatch Ord tests
    // -----------------------------------------------------------------------

    #[test]
    fn test_contested_index_field_match_ord_regex_same_length() {
        let a = ContestedIndexFieldMatch::Regex(LazyRegex::new("ab".to_string()));
        let b = ContestedIndexFieldMatch::Regex(LazyRegex::new("cd".to_string()));
        // Same length means Equal
        assert_eq!(a.cmp(&b), Ordering::Equal);
    }

    #[test]
    fn test_contested_index_field_match_ord_integer_equal() {
        let a = ContestedIndexFieldMatch::PositiveIntegerMatch(100);
        let b = ContestedIndexFieldMatch::PositiveIntegerMatch(100);
        assert_eq!(a.cmp(&b), Ordering::Equal);
    }

    #[test]
    fn test_contested_index_field_match_partial_ord_regex_vs_integer() {
        let regex = ContestedIndexFieldMatch::Regex(LazyRegex::new("abc".to_string()));
        let integer = ContestedIndexFieldMatch::PositiveIntegerMatch(10);
        assert_eq!(regex.partial_cmp(&integer), Some(Ordering::Less));
        assert_eq!(integer.partial_cmp(&regex), Some(Ordering::Greater));
    }

    #[test]
    fn test_contested_index_field_match_partial_ord_integers() {
        let a = ContestedIndexFieldMatch::PositiveIntegerMatch(5);
        let b = ContestedIndexFieldMatch::PositiveIntegerMatch(10);
        assert_eq!(a.partial_cmp(&b), Some(Ordering::Less));
        assert_eq!(b.partial_cmp(&a), Some(Ordering::Greater));
        let c = ContestedIndexFieldMatch::PositiveIntegerMatch(5);
        assert_eq!(a.partial_cmp(&c), Some(Ordering::Equal));
    }

    #[test]
    fn test_contested_index_field_match_partial_ord_regex_by_length() {
        let short = ContestedIndexFieldMatch::Regex(LazyRegex::new("x".to_string()));
        let long = ContestedIndexFieldMatch::Regex(LazyRegex::new("xxxxxxxxxxxx".to_string()));
        assert_eq!(short.partial_cmp(&long), Some(Ordering::Less));
        assert_eq!(long.partial_cmp(&short), Some(Ordering::Greater));
    }

    // -----------------------------------------------------------------------
    // Additional IndexProperty::TryFrom<BTreeMap> tests
    // -----------------------------------------------------------------------

    #[test]
    fn test_index_property_try_from_unknown_direction() {
        let mut map = BTreeMap::new();
        map.insert("field".to_string(), "up".to_string());
        let result = IndexProperty::try_from(map);
        assert!(result.is_err());
        let err_msg = format!("{}", result.unwrap_err());
        assert!(err_msg.contains("up"));
    }

    #[test]
    fn test_index_property_try_from_empty_map() {
        let map: BTreeMap<String, String> = BTreeMap::new();
        let result = IndexProperty::try_from(map);
        assert!(result.is_err());
        let err_msg = format!("{}", result.unwrap_err());
        assert!(err_msg.contains("empty"));
    }

    #[test]
    fn test_index_property_try_from_three_entries_error() {
        let mut map = BTreeMap::new();
        map.insert("a".to_string(), "asc".to_string());
        map.insert("b".to_string(), "desc".to_string());
        map.insert("c".to_string(), "asc".to_string());
        let result = IndexProperty::try_from(map);
        assert!(result.is_err());
        let err_msg = format!("{}", result.unwrap_err());
        assert!(err_msg.contains("more than one"));
    }
    // -----------------------------------------------------------------------
    // `rangeCountable` implies `countable` (generation 3 and later)
    // -----------------------------------------------------------------------

    fn pre_v3_admissions() -> IndexGrammarAdmissions {
        IndexGrammarAdmissions {
            ranked: false,
            time_range: false,
            integer_range: false,
            terminal: false,
            preallocated: false,
            outlives_delete: false,
            skip_if_absent: false,
            summable_off_count_index: false,
            range_countable_implies_countable: false,
            no_locking_resolution: false,
        }
    }

    /// `rangeCountable: true` with `countable` omitted promotes the index to
    /// `Countable`, exactly as the doctype-level `rangeCountable` implies
    /// `documentsCountable` and as `averageable` promotes `countable`.
    #[test]
    fn test_index_try_from_range_countable_alone_promotes_countable() {
        let index_map = ranked_index_map(vec![("rangeCountable", Value::Bool(true))]);
        let index = Index::try_from_value_map(index_map.as_slice(), v3_admissions())
            .expect("rangeCountable alone is a complete declaration from generation 3");
        assert!(index.range_countable);
        assert_eq!(index.countable, IndexCountability::Countable);
    }

    /// An explicit `countableAllowingOffset` still picks the value level's
    /// tree and is kept, not overwritten by the promotion.
    #[test]
    fn test_index_try_from_range_countable_keeps_explicit_allowing_offset() {
        let index_map = ranked_index_map(vec![
            (
                "countable",
                Value::Text("countableAllowingOffset".to_string()),
            ),
            ("rangeCountable", Value::Bool(true)),
        ]);
        let index = Index::try_from_value_map(index_map.as_slice(), v3_admissions())
            .expect("an explicit countable tier beside rangeCountable is fine");
        assert!(index.range_countable);
        assert_eq!(index.countable, IndexCountability::CountableAllowingOffset);
    }

    /// An explicit `notCountable` (either spelling) beside a true
    /// `rangeCountable` is a contradiction and is refused with a message
    /// naming what to remove.
    #[test]
    fn test_index_try_from_range_countable_with_explicit_not_countable_rejected() {
        for not_countable in [Value::Text("notCountable".to_string()), Value::Bool(false)] {
            let index_map = ranked_index_map(vec![
                ("countable", not_countable.clone()),
                ("rangeCountable", Value::Bool(true)),
            ]);
            let result = Index::try_from_value_map(index_map.as_slice(), v3_admissions());
            let msg = format!(
                "{:?}",
                result.expect_err("countable: notCountable contradicts rangeCountable: true")
            );
            assert!(
                msg.contains("rangeCountable: true implies a countable index")
                    && msg.contains("notCountable"),
                "{not_countable:?}: the error must name the contradiction; got {msg}"
            );
        }
    }

    /// `rangeCountable: false` asks for nothing, so an omitted `countable`
    /// stays `NotCountable` and nothing is promoted.
    #[test]
    fn test_index_try_from_range_countable_false_promotes_nothing() {
        let index_map = ranked_index_map(vec![("rangeCountable", Value::Bool(false))]);
        let index = Index::try_from_value_map(index_map.as_slice(), v3_admissions())
            .expect("rangeCountable: false is an opt-out");
        assert!(!index.range_countable);
        assert_eq!(index.countable, IndexCountability::NotCountable);
    }

    /// Below generation 3 the parser keeps demanding an explicit countable
    /// `countable`, byte-for-byte the error it always raised, matching the
    /// `rangeCountable` -> `countable` row of the frozen v1 and v2
    /// meta-schemas.
    #[test]
    fn test_index_try_from_range_countable_alone_rejected_when_grammar_disallows() {
        let index_map = ranked_index_map(vec![("rangeCountable", Value::Bool(true))]);
        let result = Index::try_from_value_map(index_map.as_slice(), pre_v3_admissions());
        let msg = format!(
            "{:?}",
            result.expect_err("pre-v3 grammar must keep rejecting the omission")
        );
        assert!(
            msg.contains("rangeCountable requires countable to be"),
            "pre-v3 rejection must be the original error; got {msg}"
        );
    }
}

// --- canonical conversion trait impls (unification pass 1) ---
#[cfg(all(feature = "json-conversion", feature = "serde-conversion"))]
impl JsonConvertible for OrderBy {}

#[cfg(all(feature = "value-conversion", feature = "serde-conversion"))]
impl ValueConvertible for OrderBy {}

#[cfg(all(feature = "json-conversion", feature = "serde-conversion"))]
impl JsonConvertible for ContestedIndexResolution {}

#[cfg(all(feature = "value-conversion", feature = "serde-conversion"))]
impl ValueConvertible for ContestedIndexResolution {}

#[cfg(all(feature = "json-conversion", feature = "serde-conversion"))]
impl JsonConvertible for ContestedIndexFieldMatch {}

#[cfg(all(feature = "value-conversion", feature = "serde-conversion"))]
impl ValueConvertible for ContestedIndexFieldMatch {}

#[cfg(all(feature = "json-conversion", feature = "serde-conversion"))]
impl JsonConvertible for ContestedIndexInformation {}

#[cfg(all(feature = "value-conversion", feature = "serde-conversion"))]
impl ValueConvertible for ContestedIndexInformation {}

#[cfg(all(feature = "json-conversion", feature = "serde-conversion"))]
impl JsonConvertible for Index {}

#[cfg(all(feature = "value-conversion", feature = "serde-conversion"))]
impl ValueConvertible for Index {}

#[cfg(all(feature = "json-conversion", feature = "serde-conversion"))]
impl JsonConvertible for IndexProperty {}

#[cfg(all(feature = "value-conversion", feature = "serde-conversion"))]
impl ValueConvertible for IndexProperty {}

#[cfg(all(feature = "json-conversion", feature = "serde-conversion"))]
impl JsonConvertible for IndexCountability {}

#[cfg(all(feature = "value-conversion", feature = "serde-conversion"))]
impl ValueConvertible for IndexCountability {}

#[cfg(all(
    test,
    feature = "json-conversion",
    feature = "value-conversion",
    feature = "serde-conversion"
))]
mod json_convertible_tests {
    use super::*;

    fn ix_info_fixture() -> ContestedIndexInformation {
        ContestedIndexInformation::default()
    }

    #[test]
    fn json_round_trip_contested_index_information() {
        use crate::serialization::JsonConvertible;
        let original = ix_info_fixture();
        let json = original.to_json().expect("to_json");
        let recovered = ContestedIndexInformation::from_json(json).expect("from_json");
        assert_eq!(original, recovered);
    }

    #[test]
    fn value_round_trip_contested_index_information() {
        use crate::serialization::ValueConvertible;
        let original = ix_info_fixture();
        let value = original.to_object().expect("to_object");
        let recovered = ContestedIndexInformation::from_object(value).expect("from_object");
        assert_eq!(original, recovered);
    }

    #[test]
    fn json_round_trip_order_by() {
        use crate::serialization::JsonConvertible;
        for original in [OrderBy::Asc, OrderBy::Desc] {
            let json = original.to_json().expect("to_json");
            let recovered = OrderBy::from_json(json).expect("from_json");
            assert_eq!(original, recovered, "variant: {:?}", original);
        }
    }

    #[test]
    fn json_round_trip_contested_index_resolution() {
        use crate::serialization::JsonConvertible;
        let original = ContestedIndexResolution::MasternodeVote;
        let json = original.to_json().expect("to_json");
        let recovered = ContestedIndexResolution::from_json(json).expect("from_json");
        assert_eq!(original, recovered);
    }

    // --- ContestedIndexFieldMatch (internal `$type` tag) ---
    // Wire shape: internally tagged with a uniform `value` payload.
    //   `{"$type":"regex","value":"<pattern>"}` -> Regex(LazyRegex)
    //   `{"$type":"positiveIntegerMatch","value":<u128>}` -> PositiveIntegerMatch
    // LazyRegex serializes as the bare regex string via
    // `serde(from = "String", into = "String")`, carried in `value`.

    #[test]
    fn json_round_trip_contested_index_field_match_regex() {
        use crate::serialization::JsonConvertible;
        let original = ContestedIndexFieldMatch::Regex(LazyRegex::new("^dash$".to_string()));
        let json = original.to_json().expect("to_json");
        assert_eq!(
            json,
            serde_json::json!({ "$type": "regex", "value": "^dash$" })
        );
        let recovered = ContestedIndexFieldMatch::from_json(json).expect("from_json");
        match recovered {
            ContestedIndexFieldMatch::Regex(r) => assert_eq!(r.as_str(), "^dash$"),
            other => panic!("expected Regex, got {:?}", other),
        }
    }

    #[test]
    fn json_round_trip_contested_index_field_match_positive_integer() {
        use crate::serialization::JsonConvertible;
        let original = ContestedIndexFieldMatch::PositiveIntegerMatch(42);
        let json = original.to_json().expect("to_json");
        assert_eq!(
            json,
            serde_json::json!({ "$type": "positiveIntegerMatch", "value": 42 })
        );
        let recovered = ContestedIndexFieldMatch::from_json(json).expect("from_json");
        match recovered {
            ContestedIndexFieldMatch::PositiveIntegerMatch(n) => assert_eq!(n, 42),
            other => panic!("expected PositiveIntegerMatch, got {:?}", other),
        }
    }

    #[test]
    fn value_round_trip_contested_index_field_match_regex() {
        use crate::serialization::ValueConvertible;
        let original = ContestedIndexFieldMatch::Regex(LazyRegex::new("[a-z]+".to_string()));
        let value = original.to_object().expect("to_object");
        // LazyRegex serializes as a bare string in non-HR Value too.
        assert_eq!(
            value,
            platform_value::platform_value!({ "$type": "regex", "value": "[a-z]+" })
        );
        let recovered = ContestedIndexFieldMatch::from_object(value).expect("from_object");
        match recovered {
            ContestedIndexFieldMatch::Regex(r) => assert_eq!(r.as_str(), "[a-z]+"),
            other => panic!("expected Regex, got {:?}", other),
        }
    }

    #[test]
    fn value_round_trip_contested_index_field_match_positive_integer() {
        use crate::serialization::ValueConvertible;
        let original = ContestedIndexFieldMatch::PositiveIntegerMatch(u128::MAX);
        let value = original.to_object().expect("to_object");
        // u128::MAX exceeds u64::MAX, so it's encoded as a string (Content-safe;
        // serde's internal-tag buffer can't hold a 128-bit int). Values that fit
        // in u64 stay numeric.
        assert_eq!(
            value,
            platform_value::platform_value!({ "$type": "positiveIntegerMatch", "value": "340282366920938463463374607431768211455" })
        );
        let recovered = ContestedIndexFieldMatch::from_object(value).expect("from_object");
        match recovered {
            ContestedIndexFieldMatch::PositiveIntegerMatch(n) => assert_eq!(n, u128::MAX),
            other => panic!("expected PositiveIntegerMatch, got {:?}", other),
        }
    }

    // --- Index / IndexProperty / IndexCountability (count + sum fields from
    // base PRs #3623 / #3661) ---

    fn index_fixture() -> Index {
        Index {
            name: "byOwnerAndPrice".to_string(),
            properties: vec![
                IndexProperty {
                    name: "ownerId".to_string(),
                    ascending: true,
                },
                IndexProperty {
                    name: "price".to_string(),
                    ascending: false,
                },
            ],
            unique: false,
            null_searchable: true,
            contested_index: None,
            countable: IndexCountability::CountableAllowingOffset,
            range_countable: true,
            summable: Some("price".to_string()),
            range_summable: true,
            // Ranking axes set asymmetrically on purpose: the round-trip has to
            // prove each flag survives independently, which a uniform
            // all-true / all-false fixture cannot.
            ranked_countable: true,
            ranked_countable_at: vec![],
            ranked_summable_at: Vec::new(),
            ranked_averageable_at: Vec::new(),
            ranked_summable: false,
            ranked_averageable: true,
            time_range: None,
            integer_range: None,
            terminal: None,
            preallocated: false,
            outlives_delete: false,
            skip_if_absent: false,
            skip_if_absent_properties: Vec::new(),
            summable_off_count_index: None,
            indexed_array: None,
        }
    }

    #[test]
    fn index_json_round_trip_with_full_wire_shape() {
        use crate::serialization::JsonConvertible;
        let original = index_fixture();
        let json = original.to_json().expect("to_json");
        // Internal (non-user-authored) shape: snake_case field names, no
        // rename_all on the struct. `countable` is the camelCase-renamed
        // IndexCountability unit enum.
        assert_eq!(
            json,
            serde_json::json!({
                "name": "byOwnerAndPrice",
                "properties": [
                    {"name": "ownerId", "ascending": true},
                    {"name": "price", "ascending": false},
                ],
                "unique": false,
                "null_searchable": true,
                "contested_index": serde_json::Value::Null,
                "countable": "countableAllowingOffset",
                "range_countable": true,
                "summable": "price",
                "range_summable": true,
                "ranked_countable": true,
                "ranked_countable_at": serde_json::json!([]),
                "ranked_summable": false,
                "ranked_summable_at": serde_json::json!([]),
                "ranked_averageable": true,
                "ranked_averageable_at": serde_json::json!([]),
                "time_range": serde_json::Value::Null,
                "integer_range": serde_json::Value::Null,
                "terminal": serde_json::Value::Null,
                "preallocated": false,
                "outlives_delete": false,
                "skip_if_absent": false,
                "skip_if_absent_properties": serde_json::json!([]),
                "summable_off_count_index": serde_json::Value::Null,
            })
        );
        let recovered = Index::from_json(json).expect("from_json");
        assert_eq!(original, recovered);
    }

    /// `ranked_countable_at` deserializes all three wire spellings: the
    /// current array, plus the legacy `null` and bare-string forms from
    /// its `Option<String>` era. An absent key keeps the `serde(default)`
    /// path.
    #[test]
    fn index_json_accepts_legacy_ranked_countable_at_shapes() {
        use crate::serialization::JsonConvertible;
        let mut json = serde_json::to_value(index_fixture()).expect("serialize");

        for (wire_value, expected) in [
            (serde_json::Value::Null, Vec::<String>::new()),
            (serde_json::json!("hashtag"), vec!["hashtag".to_string()]),
            (
                serde_json::json!(["hashtag", "postId"]),
                vec!["hashtag".to_string(), "postId".to_string()],
            ),
        ] {
            json["ranked_countable_at"] = wire_value.clone();
            let recovered = Index::from_json(json.clone())
                .unwrap_or_else(|e| panic!("{wire_value:?} must deserialize: {e}"));
            assert_eq!(
                recovered.ranked_countable_at, expected,
                "for {wire_value:?}"
            );
        }

        let mut object = json.as_object().expect("object").clone();
        object.remove("ranked_countable_at");
        let recovered = Index::from_json(serde_json::Value::Object(object))
            .expect("an absent key must default");
        assert_eq!(recovered.ranked_countable_at, Vec::<String>::new());
    }

    #[test]
    fn index_value_round_trip() {
        use crate::serialization::ValueConvertible;
        let original = index_fixture();
        let value = original.to_object().expect("to_object");
        let recovered = Index::from_object(value).expect("from_object");
        assert_eq!(original, recovered);
    }

    /// JSON serialized before the count (#3623) and sum (#3661) fields existed
    /// must still deserialize — the four new fields default (NotCountable /
    /// false / None / false). Without `serde(default)` this fails with
    /// "missing field `countable`". The three ranking flags (added later still,
    /// for the PV14 ranked-aggregate grammar) default the same way.
    #[test]
    fn index_deserializes_pre_count_sum_json() {
        use crate::serialization::JsonConvertible;
        let old_json = serde_json::json!({
            "name": "byOwner",
            "properties": [{"name": "ownerId", "ascending": true}],
            "unique": true,
            "null_searchable": false,
            "contested_index": serde_json::Value::Null,
        });
        let recovered = Index::from_json(old_json).expect("pre-#3623 JSON must deserialize");
        assert_eq!(recovered.countable, IndexCountability::NotCountable);
        assert!(!recovered.range_countable);
        assert_eq!(recovered.summable, None);
        assert!(!recovered.range_summable);
        assert!(!recovered.ranked_countable);
        assert!(!recovered.ranked_summable);
        assert!(!recovered.ranked_averageable);
    }

    /// JSON that predates only the *ranking* flags (it already carries the
    /// count and sum fields) must also deserialize, with all three ranking
    /// axes defaulting to `false`. This is the shape any `Index` serialized
    /// between the sum work and the PV14 ranked grammar has.
    #[test]
    fn index_deserializes_pre_ranked_json() {
        use crate::serialization::JsonConvertible;
        let old_json = serde_json::json!({
            "name": "byOwnerAndPrice",
            "properties": [{"name": "ownerId", "ascending": true}],
            "unique": false,
            "null_searchable": true,
            "contested_index": serde_json::Value::Null,
            "countable": "countable",
            "range_countable": true,
            "summable": "price",
            "range_summable": true,
        });
        let recovered = Index::from_json(old_json).expect("pre-ranked JSON must deserialize");
        assert_eq!(recovered.countable, IndexCountability::Countable);
        assert!(recovered.range_countable);
        assert_eq!(recovered.summable.as_deref(), Some("price"));
        assert!(recovered.range_summable);
        assert!(!recovered.ranked_countable);
        assert!(!recovered.ranked_summable);
        assert!(!recovered.ranked_averageable);
    }

    #[test]
    fn index_property_json_round_trip_with_full_wire_shape() {
        use crate::serialization::JsonConvertible;
        let original = IndexProperty {
            name: "ownerId".to_string(),
            ascending: false,
        };
        let json = original.to_json().expect("to_json");
        assert_eq!(
            json,
            serde_json::json!({"name": "ownerId", "ascending": false})
        );
        let recovered = IndexProperty::from_json(json).expect("from_json");
        assert_eq!(original, recovered);
    }

    #[test]
    fn index_property_value_round_trip_with_full_wire_shape() {
        use crate::serialization::ValueConvertible;
        use platform_value::platform_value;
        let original = IndexProperty {
            name: "ownerId".to_string(),
            ascending: false,
        };
        let value = original.to_object().expect("to_object");
        assert_eq!(
            value,
            platform_value!({"name": "ownerId", "ascending": false})
        );
        let recovered = IndexProperty::from_object(value).expect("from_object");
        assert_eq!(original, recovered);
    }

    #[test]
    fn index_countability_round_trips_all_variants() {
        use crate::serialization::{JsonConvertible, ValueConvertible};
        let cases = [
            (IndexCountability::NotCountable, "notCountable"),
            (IndexCountability::Countable, "countable"),
            (
                IndexCountability::CountableAllowingOffset,
                "countableAllowingOffset",
            ),
        ];
        for (original, expected) in cases {
            let json_v = original.to_json().expect("to_json");
            assert_eq!(json_v, serde_json::json!(expected));
            assert_eq!(
                IndexCountability::from_json(json_v).expect("from_json"),
                original
            );
            let value = original.to_object().expect("to_object");
            assert_eq!(value, platform_value::Value::Text(expected.to_string()));
            assert_eq!(
                IndexCountability::from_object(value).expect("from_object"),
                original
            );
        }
    }
}
