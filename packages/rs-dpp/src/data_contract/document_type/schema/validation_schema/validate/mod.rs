//! The native validator of a document type's schema, [`DocumentSchemaValidator`], built and run
//! by the generation of `validation_schema` that built it. Generation 0, which protocol version
//! 15 selects, is in `v0`.

use super::ValidationSchema;
use crate::consensus::ConsensusError;
use crate::data_contract::errors::DataContractError;
use crate::ProtocolError;
use platform_value::Value;
#[cfg(feature = "validation")]
use platform_version::version::fee::document_validation::FeeDocumentValidationVersion;
use platform_version::version::FeatureVersion;
use serde_json::Value as JsonValue;
use std::collections::BTreeMap;
#[cfg(feature = "validation")]
use std::collections::HashSet;
use std::sync::Arc;
#[cfg(feature = "validation")]
use std::sync::OnceLock;

mod pattern;
#[cfg(feature = "validation")]
pub(crate) mod units;
mod v0;

use pattern::PatternCell;

/// Registration's native schema checks compare values and read list uniqueness as
/// generation 0 does.
#[cfg(feature = "validation")]
pub(crate) use v0::{equal_json, is_unique};
/// The schema checks of protocol versions 1 to 14 read a format and compare numbers as
/// generation 0 does.
#[cfg(feature = "legacy-schema-validation")]
pub(crate) use v0::{format_admits, is_multiple_of, num_gt, num_lt, Num};

/// How much of an `enum`'s allowed values a violation lists, in its parameters and its
/// message: the longest run of them, from the first the schema writes, of at most
/// `max_values` values, each `null`, a boolean, a number or a string, whose JSON takes at most
/// `max_bytes` bytes together. The others are counted, not listed, so the error stays small
/// whatever the enum holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnumViolationListing {
    /// The most allowed values listed.
    pub max_values: usize,
    /// The most bytes the listed values' JSON takes together.
    pub max_bytes: usize,
}

/// A document type's validation schema ready to check document values: each of its patterns
/// checked to parse, and compiled the first time a value reaches it, and the generation of
/// `validation_schema` that built it, which checks them. The schema is shared, so a clone, or
/// a validator built from a schema read back from a stored form, copies no node of it.
#[derive(Debug, Clone)]
pub struct DocumentSchemaValidator {
    generation: FeatureVersion,
    schema: Arc<ValidationSchema>,
    /// Every `pattern` the schema holds, by the pattern as written.
    patterns: BTreeMap<String, PatternCell>,
    /// The schemas a text can reach a `pattern` through, by where they are held in
    /// `schema`, which every clone shares: unset until the charge for matching a
    /// document's texts is first counted (`pattern_match_fee`).
    #[cfg(feature = "validation")]
    nodes_leading_to_a_pattern: OnceLock<HashSet<usize>>,
}

impl DocumentSchemaValidator {
    /// The validator of `schema` as generation 0 builds it. Refuses a `pattern` that does
    /// not parse and a property declared twice, which the builder refuses already, and a
    /// chain of `$ref`s that returns to where it started without entering the value.
    pub fn new(schema: ValidationSchema) -> Result<Self, DataContractError> {
        Self::with_patterns_v0(Arc::new(schema))
    }

    /// The validator of `schema` as generation `generation` of `validation_schema` builds it,
    /// with every pattern it holds checked to parse and none compiled, whether the schema was
    /// built from a document schema or read back from a stored form. Refuses a generation this
    /// module does not know.
    pub(crate) fn with_patterns(
        schema: Arc<ValidationSchema>,
        generation: FeatureVersion,
    ) -> Result<Self, ProtocolError> {
        match generation {
            0 => Ok(Self::with_patterns_v0(schema)?),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentSchemaValidator::with_patterns".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    /// The credits matching the texts of a document with these `properties` against the
    /// patterns of the schema they reach is charged, or some number above `most` once the
    /// count passes it, where counting stops. Nothing is matched or compiled. The
    /// generation that built the validator counts, as it is the one that checks.
    #[cfg(feature = "validation")]
    pub(crate) fn pattern_match_fee(
        &self,
        properties: &BTreeMap<String, Value>,
        fees: &FeeDocumentValidationVersion,
        most: u64,
        max_value_depth: Option<usize>,
    ) -> Result<u64, ProtocolError> {
        match self.generation {
            0 => Ok(self.pattern_match_fee_v0(properties, fees, most, max_value_depth)),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentSchemaValidator::pattern_match_fee".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    /// The first violation of `instance`, the JSON the document validator converts a
    /// document's properties to, as the JSON Schema error that reports it and as the
    /// generation that built the validator checks it: none when it satisfies the schema.
    /// Consensus reports only the first violation, so the check stops there.
    /// The generation of `validation_schema` that built the validator, and checks with it.
    pub(crate) fn generation(&self) -> FeatureVersion {
        self.generation
    }

    /// Compiles every pattern the validator holds, as registration does before it accepts a
    /// type, and refuses the first that does not compile: a value reaching it would be
    /// refused. The patterns stay compiled for the documents the validator checks.
    #[cfg(feature = "validation")]
    pub(crate) fn compile_patterns(&self) -> Result<(), ProtocolError> {
        match self.generation {
            0 => Ok(self.compile_patterns_v0()?),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentSchemaValidator::compile_patterns".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    /// How many of the validator's patterns it has compiled, or found not to compile.
    #[cfg(test)]
    pub(crate) fn attempted_patterns(&self) -> usize {
        self.patterns
            .values()
            .filter(|pattern| pattern.attempted())
            .count()
    }

    /// The validation schema the validator checks against.
    pub(crate) fn schema(&self) -> &ValidationSchema {
        &self.schema
    }

    /// The first violation of `instance` as the consensus error reporting it. The walk's
    /// recursion is bounded at `max_value_depth` value-nesting levels (`None` for no bound):
    /// the walk refuses a value it descends past that depth, with the error the document
    /// validator's depth check gives a too-deep value. That check, which runs before the
    /// walk, is what bounds a document's own value depth; this bound guards the walk's
    /// recursion for a caller that reaches it another way. The generation that built the
    /// validator checks it. With `Some(enum_listing)`, an `enum` violation lists the longest
    /// leading run of the allowed values that stays within its `max_values` and `max_bytes`,
    /// stopping before an array or an object, and counts the others; `None` lists them all.
    pub fn validate(
        &self,
        instance: &JsonValue,
        max_value_depth: Option<usize>,
        enum_listing: Option<EnumViolationListing>,
    ) -> Result<Option<ConsensusError>, ProtocolError> {
        match self.generation {
            0 => self.validate_v0(instance, max_value_depth, enum_listing),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentSchemaValidator::validate".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    /// [`Self::validate`] of a document's properties read as the platform values they are:
    /// the result [`Self::validate`] gives the JSON `instance` converts to
    /// (`Value::try_into_validating_json`), the same verdict and the same error, without
    /// converting it. A value with no JSON form is refused with the error the conversion
    /// gives it.
    ///
    /// For document validation alone, which has checked two things of `instance` before it
    /// calls this: that no map repeats a key (the conversion keeps the last entry of a
    /// repeated key and this walk reads the first), and how deep it nests (what a violation
    /// says of a value is written from the whole value). Hence not public.
    pub(crate) fn validate_value(
        &self,
        instance: &Value,
        max_value_depth: Option<usize>,
        enum_listing: Option<EnumViolationListing>,
    ) -> Result<Option<ConsensusError>, ProtocolError> {
        match self.generation {
            0 => self.validate_value_v0(instance, max_value_depth, enum_listing),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentSchemaValidator::validate_value".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }
}
