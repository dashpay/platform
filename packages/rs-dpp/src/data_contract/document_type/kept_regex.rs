use regex::{Regex, RegexBuilder};

/// What the search of a kept pattern may remember, in bytes.
const SEARCH_CACHE_BYTES: usize = 128 * 1024;

/// `pattern` compiled to be kept with its contract, `None` when it does not compile. While it
/// searches, the `regex` crate remembers what it worked out, about two megabytes for each pattern
/// and thread by default. A contract may have many patterns and a node keeps many contracts, so a
/// kept pattern gets by with less. That changes how fast it matches at most, never what it matches.
pub(crate) fn kept_regex(pattern: &str) -> Option<Regex> {
    RegexBuilder::new(pattern)
        .dfa_size_limit(SEARCH_CACHE_BYTES)
        .build()
        .ok()
}
