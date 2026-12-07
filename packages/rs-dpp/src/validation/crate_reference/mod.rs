//! The `jsonschema` crate as protocol versions 1 to 14 used it, kept for the tests alone.
//!
//! Through protocol version 14, a document type's schema was checked at registration, and
//! each document against its type's schema, by the `jsonschema` crate. Platform's own code
//! decides both now (`legacy_schema`, `native_schema`), and the crate is a dependency of the
//! tests only: this module is how it was called, so that a test can run a check both ways
//! and require the same outcome.
//!
//! A test selects it for its thread with [`select`]; while the guard it returns lives,
//! [`selected`] is true and the three places that called the crate call it again: the schema
//! check of registration ([`check_document_type_schema`]) and the schema check of a document
//! of `validate_document` 0 and 1 ([`validate_document`]). Without a guard, and in every build
//! that is not a test of this crate, Platform's own code runs.

pub(crate) mod byte_array_keyword;
mod errors;
pub(crate) mod json_schema_validator;
pub(crate) mod meta_validators;

use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use jsonschema::JSONSchema;
use meta_validators::{
    DOCUMENT_META_SCHEMA_V0, DOCUMENT_META_SCHEMA_V1, DOCUMENT_META_SCHEMA_V2,
    DOCUMENT_META_SCHEMA_V3,
};
use platform_value::Value;
use platform_version::version::PlatformVersion;
use serde_json::Value as JsonValue;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

pub(crate) use json_schema_validator::JsonSchemaValidator;

thread_local! {
    static SELECTED: Cell<bool> = const { Cell::new(false) };
    /// Whether a document is checked against its type's schema as registration compiled it.
    static AS_REGISTERED: Cell<bool> = const { Cell::new(false) };
    /// The document schemas compiled on this thread, by their JSON text: a node compiled a
    /// type's schema on its first document and kept it.
    static COMPILED: RefCell<HashMap<(bool, String), Rc<JsonSchemaValidator>>> =
        RefCell::new(HashMap::new());
}

/// Selects the crate for this thread until dropped, then gives back what was selected before.
#[must_use = "the crate is selected while the guard lives"]
pub(crate) struct Selected {
    before: bool,
}

impl Drop for Selected {
    fn drop(&mut self) {
        SELECTED.set(self.before);
    }
}

/// Selects the crate for the checks this thread runs while the guard returned lives.
pub(crate) fn select() -> Selected {
    Selected {
        before: SELECTED.replace(true),
    }
}

/// While the guard returned lives, a document this thread checks through the crate is held to
/// its type's schema as registration compiled it, patterns under the size limit of
/// registration: as the crate checked a document on the very type full validation had built.
/// Without it, as on a type read back from state.
#[must_use = "documents are checked as on a registered type while the guard lives"]
pub(crate) struct AsRegistered {
    before: bool,
}

impl Drop for AsRegistered {
    fn drop(&mut self) {
        AS_REGISTERED.set(self.before);
    }
}

pub(crate) fn as_registered() -> AsRegistered {
    AsRegistered {
        before: AS_REGISTERED.replace(true),
    }
}

/// Whether the crate is selected for this thread.
pub(crate) fn selected() -> bool {
    SELECTED.get()
}

/// Runs `check` with Platform's own code, whatever is selected around it.
pub(crate) fn natively<T>(check: impl FnOnce() -> T) -> T {
    let before = SELECTED.replace(false);
    let checked = check();
    SELECTED.set(before);
    checked
}

/// Pick the document meta-schema for a `document_type_schema` table value.
pub(crate) fn select_document_meta_schema(
    document_type_schema_version: u16,
    method_name: &str,
) -> Result<&'static JSONSchema, ProtocolError> {
    Ok(match document_type_schema_version {
        0 => &*DOCUMENT_META_SCHEMA_V0,
        1 => &*DOCUMENT_META_SCHEMA_V1,
        2 => &*DOCUMENT_META_SCHEMA_V2,
        3 => &*DOCUMENT_META_SCHEMA_V3,
        version => {
            return Err(ProtocolError::UnknownVersionMismatch {
                method: method_name.to_string(),
                known_versions: vec![0, 1, 2, 3],
                received: version,
            })
        }
    })
}

/// The schema check of registration as the crate ran it: the enriched schema converted to its
/// validating JSON form, checked against the generation's document meta-schema, and compiled
/// as registration compiled it.
pub(crate) fn check_document_type_schema(
    root_schema: &Value,
    document_type_schema_version: u16,
    meta_schema_method_name: &str,
    platform_version: &PlatformVersion,
) -> Result<(), ProtocolError> {
    // Make sure JSON Schema is compilable
    let root_json_schema = root_schema.try_to_validating_json().map_err(|e| {
        ProtocolError::ConsensusError(
            ConsensusError::BasicError(BasicError::ValueError(e.into())).into(),
        )
    })?;

    // Select the appropriate document meta-schema based on platform version
    let meta_schema =
        select_document_meta_schema(document_type_schema_version, meta_schema_method_name)?;

    // Validate against JSON Schema
    meta_schema
        .validate(&root_json_schema)
        .map_err(|mut errs| ConsensusError::from(errs.next().unwrap()))?;

    JsonSchemaValidator::new().compile(&root_json_schema, platform_version)?;

    Ok(())
}

/// The schema check of a document as the crate ran it on a node: against the type's enriched
/// schema `root_json_schema`, compiled with the crate's default options the first time a
/// document reaches it, as a contract read back from state was, and kept; or, under
/// [`as_registered`], compiled as registration compiled it.
pub(crate) fn validate_document(
    root_json_schema: &JsonValue,
    json_value: &JsonValue,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, ProtocolError> {
    let as_registered = AS_REGISTERED.get();
    let key = (as_registered, root_json_schema.to_string());
    if let Some(compiled) = COMPILED.with_borrow(|compiled| compiled.get(&key).cloned()) {
        return compiled.validate(json_value, platform_version);
    }
    let validator = JsonSchemaValidator::new();
    let result = if as_registered {
        validator.compile(root_json_schema, platform_version)?;
        validator.validate(json_value, platform_version)?
    } else {
        validator.compile_and_validate(root_json_schema, json_value, platform_version)?
    };
    COMPILED.with_borrow_mut(|compiled| compiled.insert(key, Rc::new(validator)));
    Ok(result)
}
