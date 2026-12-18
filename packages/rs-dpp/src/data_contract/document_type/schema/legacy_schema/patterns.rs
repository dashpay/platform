//! The patterns of a schema, compiled as the JSON Schema validator of protocol versions 1 to
//! 14 compiled them, each once.

use crate::data_contract::document_type::schema::validation_schema::validator_regex_within;
use regex::{Regex, RegexBuilder};
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, PoisonError, RwLock};

/// The patterns of one schema under one regex size limit, each compiled the first time it is
/// asked for and kept, with those the `regex` crate does not compile.
///
/// The cache is the only interior mutability of a compiled schema. Compiling is a pure
/// function of the pattern and the limit, so when a pattern is compiled, and by which thread,
/// changes no verdict.
pub(super) struct Patterns {
    /// The `regex` crate's size limit for a compiled pattern: `None` for its default.
    size_limit: Option<usize>,
    /// The `pattern`s, rewritten as the validator rewrote one before compiling it.
    converted: RwLock<HashMap<String, Option<Arc<Regex>>>>,
    /// The names of `patternProperties`, compiled as written.
    as_written: RwLock<HashMap<String, Option<Arc<Regex>>>>,
}

impl Patterns {
    pub(super) fn new(size_limit: Option<usize>) -> Self {
        Self {
            size_limit,
            converted: RwLock::new(HashMap::new()),
            as_written: RwLock::new(HashMap::new()),
        }
    }

    /// The size limit patterns compile under.
    pub(super) fn size_limit(&self) -> Option<usize> {
        self.size_limit
    }

    /// A `pattern`, with the validator's rewrites applied
    /// ([`validator_regex_within`]); `None` when it does not compile.
    pub(super) fn converted(&self, pattern: &str) -> Option<Arc<Regex>> {
        kept(&self.converted, pattern, || {
            validator_regex_within(pattern, self.size_limit)
        })
    }

    /// A name of `patternProperties`, compiled as written; `None` when it does not compile.
    pub(super) fn as_written(&self, pattern: &str) -> Option<Arc<Regex>> {
        kept(&self.as_written, pattern, || {
            let mut builder = RegexBuilder::new(pattern);
            if let Some(size_limit) = self.size_limit {
                builder.size_limit(size_limit);
            }
            builder.build().ok()
        })
    }
}

/// The pattern kept in `cache`, compiled with `compile` when it is not there yet. A lock a
/// panicking thread left poisoned still guards a map every entry of which is whole, so it is
/// read as it is.
fn kept(
    cache: &RwLock<HashMap<String, Option<Arc<Regex>>>>,
    pattern: &str,
    compile: impl FnOnce() -> Option<Regex>,
) -> Option<Arc<Regex>> {
    if let Some(known) = cache
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .get(pattern)
    {
        return known.clone();
    }
    let compiled = compile().map(Arc::new);
    cache
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(pattern.to_string())
        .or_insert(compiled)
        .clone()
}

/// The size limit alone: which patterns have been compiled yet is no part of what a schema
/// checks.
impl fmt::Debug for Patterns {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Patterns")
            .field("size_limit", &self.size_limit)
            .finish()
    }
}
