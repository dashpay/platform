//! The schemas of protocol versions 1 to 14, checked in Platform's own code.
//!
//! Through protocol version 14 a document type's schema is JSON Schema, draft 2020-12: a
//! contract's documents are held to it as written, and the schema itself is held to a
//! document meta-schema, also JSON Schema, at registration. Those versions decided both with
//! a JSON Schema validator this module replaces, deciding as it did: a [`LegacySchema`] is a
//! schema compiled as that validator compiled one ([`compile`]), and
//! [`LegacySchema::validate`] holds a value to it as that validator did ([`evaluate`]), for
//! the keywords it built under draft 2020-12 and in the way it built each. Protocol version
//! 15 and later check a schema and a document against typed rules instead
//! ([`validation_schema`](super::validation_schema)) and read nothing here.

mod compile;
mod evaluate;
mod patterns;
mod root_keys;
#[cfg(test)]
pub(crate) mod tests;
mod unique;

use crate::consensus::basic::json_schema_error::JsonSchemaError;
use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use compile::{Compile, View};
use evaluate::{References, Run};
use patterns::Patterns;
use root_keys::root_follows_the_draft_meta_schema;
use serde_json::{json, Value as JsonValue};
use std::collections::HashMap;
use std::fmt;
use std::sync::RwLock;

pub(crate) use compile::Refusal;
pub(crate) use evaluate::Violation;
#[cfg(test)]
pub(crate) use unique::same_json_form;
pub(crate) use unique::unique_as_the_meta_schema_check_compared;

/// The regex size limit a schema's patterns were compiled under at registration, and the
/// document meta-schemas v1 to v3 read a `pattern` under. A contract read back from state,
/// and document meta-schema v0, compiled patterns under the `regex` crate's default instead.
pub(crate) const REGISTRATION_PATTERN_SIZE_LIMIT: usize = 5 * (1 << 20);

/// A schema compiled as the JSON Schema validator of protocol versions 1 to 14 compiled one.
pub(crate) struct LegacySchema {
    root: JsonValue,
    patterns: Patterns,
    references: References,
}

impl LegacySchema {
    /// Compiles `root`, its patterns under `pattern_size_limit` (`None` for the `regex`
    /// crate's default), or refuses it as that compile did.
    pub(crate) fn compile(
        root: JsonValue,
        pattern_size_limit: Option<usize>,
    ) -> Result<Self, Refusal> {
        let patterns = Patterns::new(pattern_size_limit);
        refuse_with(&root, &patterns)?;
        Ok(Self {
            root,
            patterns,
            references: RwLock::new(HashMap::new()),
        })
    }

    /// Holds `instance` to the schema: `Err` with what it breaks first.
    pub(crate) fn validate(&self, instance: &JsonValue) -> Result<(), Violation> {
        let view = View::new(&self.root)
            .map_err(|refusal| Violation::new(refusal.keyword, refusal.message))?;
        if Run::new(&view, &self.patterns, &self.references, false).root(instance) {
            return Ok(());
        }
        // Checked again for what it breaks, which the first check does not keep
        let mut noting = Run::new(&view, &self.patterns, &self.references, true);
        noting.root(instance);
        Err(noting.into_violation())
    }
}

/// The schema alone: what has been compiled of it yet is no part of what it checks.
impl fmt::Debug for LegacySchema {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LegacySchema")
            .field("root", &self.root)
            .field("patterns", &self.patterns)
            .finish()
    }
}

/// Refuses `root` where compiling it refused it, its patterns compiled under
/// `pattern_size_limit`, without keeping what it compiles to.
pub(crate) fn refuse_what_compiling_refuses(
    root: &JsonValue,
    pattern_size_limit: Option<usize>,
) -> Result<(), Refusal> {
    refuse_with(root, &Patterns::new(pattern_size_limit))
}

fn refuse_with(root: &JsonValue, patterns: &Patterns) -> Result<(), Refusal> {
    let view = View::new(root)?;
    root_follows_the_draft_meta_schema(root)?;
    Compile::new(&view, patterns).schema(root, &view.root_base()?)
}

impl From<Refusal> for JsonSchemaError {
    fn from(refusal: Refusal) -> Self {
        JsonSchemaError::new(
            refusal.message,
            refusal.keyword.to_string(),
            String::new(),
            String::new(),
            json!({}).into(),
            String::new(),
        )
    }
}

impl From<Refusal> for ConsensusError {
    fn from(refusal: Refusal) -> Self {
        ConsensusError::BasicError(BasicError::JsonSchemaError(refusal.into()))
    }
}

impl From<Violation> for JsonSchemaError {
    fn from(violation: Violation) -> Self {
        JsonSchemaError::new(
            violation.message,
            violation.keyword,
            violation.instance_path,
            String::new(),
            JsonValue::Object(violation.params).into(),
            violation.property_name,
        )
    }
}

impl From<Violation> for ConsensusError {
    fn from(violation: Violation) -> Self {
        ConsensusError::BasicError(BasicError::JsonSchemaError(violation.into()))
    }
}
