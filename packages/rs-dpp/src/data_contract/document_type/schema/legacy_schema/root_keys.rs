//! What the JSON Schema validator of protocol versions 1 to 14 held the root of a schema to
//! before it compiled it: the draft 2020-12 meta-schema, as that validator read it.
//!
//! It read the meta-schema's documents with the keywords of draft 7, under which a `$ref`
//! stands alone in its object, and it followed no `$dynamicRef`, through which the meta-schema
//! reaches every schema below the root. So the check holds the root's own keywords to the
//! rules written out here, and nothing below them: [`root_follows_the_draft_meta_schema`]
//! states each.
//!
//! One rule of that check is not repeated: it read a root `pattern`, and each name of a root
//! `patternProperties`, as a regular expression in the dialect of the `fancy-regex` crate,
//! before the compile read them in the dialect of the `regex` crate. The compile here reads
//! them, so what is left out is a pattern the second dialect compiles and the first alone
//! refuses (a word boundary written `\b{start}`, a group clearing the Unicode flag); the
//! tests name the forms and hold the two readings to differ on them alone
//! (`ROOT_PATTERNS_NOT_READ_ALIKE`).
//!
//! It cannot change what a block decided. From document meta-schema v1 (protocol version 12)
//! the root of a document schema holds neither keyword, so the rule applied through protocol
//! version 11 alone, and no network runs a block of those versions again: their blocks are
//! history. That history is replayed (`legacy_schema_history`), which holds every schema
//! registered under meta-schema v0 to the outcome it had, and counts the contracts with
//! either keyword at the root of a document schema: none, on either network.

use super::compile::{Compiled, Refusal};
use super::unique::unique_as_the_meta_schema_check_compared;
use regex::Regex;
use serde_json::Value as JsonValue;
use std::sync::OnceLock;
use url::Url;

/// The JSON types `type` may name.
const SIMPLE_TYPES: [&str; 7] = [
    "array", "boolean", "integer", "null", "number", "object", "string",
];

/// A URI reference, as the validator's `uri-reference` format read one.
fn is_uri_reference(text: &str) -> bool {
    static URI_REFERENCE: OnceLock<Option<Regex>> = OnceLock::new();
    URI_REFERENCE
        .get_or_init(|| Regex::new(r"^(\w+:(/?/?))?[^#\\\s]*(#[^\\\s]*)?\z").ok())
        .as_ref()
        .is_some_and(|regex| regex.is_match(text))
}

/// An anchor's name: a letter or an underscore, then letters, digits, `-`, `.` and `_`.
fn is_anchor(text: &str) -> bool {
    let mut characters = text.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && characters.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
}

/// An integer that is not negative: unsigned, or a float with no fractional part and no sign.
fn is_count(value: &JsonValue) -> bool {
    match value {
        JsonValue::Number(number) => {
            number.is_u64()
                || (!number.is_i64() && number.as_f64().is_some_and(|n| n.fract() == 0. && n >= 0.))
        }
        _ => false,
    }
}

/// A list of strings, none twice.
fn is_string_array(value: &JsonValue) -> bool {
    value.as_array().is_some_and(|items| {
        items.iter().all(JsonValue::is_string) && unique_as_the_meta_schema_check_compared(items)
    })
}

/// Refuses `root`, a schema about to be compiled, where the draft 2020-12 meta-schema refused
/// it as the validator read that meta-schema: a root that is not an object or a boolean, or an
/// object one of whose keywords breaks the rule the meta-schema has for it. A keyword not
/// listed here, and everything below the root's own keywords, is not read.
pub(super) fn root_follows_the_draft_meta_schema(root: &JsonValue) -> Compiled {
    let map = match root {
        JsonValue::Bool(_) => return Ok(()),
        JsonValue::Object(map) => map,
        _ => {
            return Err(Refusal::new(
                "type",
                format!("{root} is a schema, which is an object or a boolean"),
            ))
        }
    };
    for (keyword, value) in map {
        if !root_keyword_follows(keyword, value) {
            return Err(Refusal::new(
                "type",
                format!("{value} is not what the root's \"{keyword}\" may hold"),
            ));
        }
    }
    Ok(())
}

fn root_keyword_follows(keyword: &str, value: &JsonValue) -> bool {
    match keyword {
        // The core vocabulary
        "$id" | "$ref" | "$dynamicRef" | "$recursiveRef" => {
            value.as_str().is_some_and(is_uri_reference)
        }
        "$schema" => value.as_str().is_some_and(|url| Url::parse(url).is_ok()),
        "$anchor" | "$dynamicAnchor" | "$recursiveAnchor" => value.as_str().is_some_and(is_anchor),
        "$vocabulary" => value.as_object().is_some_and(|vocabularies| {
            vocabularies
                .iter()
                .all(|(url, required)| Url::parse(url).is_ok() && required.is_boolean())
        }),
        "$comment" | "title" | "description" | "format" | "contentEncoding"
        | "contentMediaType" => value.is_string(),
        // The applicators: a list of schemas has one at least; what a keyword holding
        // schemas holds of them is not read
        "prefixItems" | "allOf" | "anyOf" | "oneOf" => {
            value.as_array().is_some_and(|schemas| !schemas.is_empty())
        }
        "$defs" | "definitions" | "dependencies" | "properties" | "patternProperties"
        | "dependentSchemas" => value.is_object(),
        // The validation vocabulary
        "type" => match value {
            JsonValue::Array(names) => {
                !names.is_empty()
                    && names.iter().all(is_simple_type)
                    && unique_as_the_meta_schema_check_compared(names)
            }
            name => is_simple_type(name),
        },
        "enum" | "examples" => value.is_array(),
        "multipleOf" => match value {
            JsonValue::Number(number) => {
                if let Some(number) = number.as_u64() {
                    number > 0
                } else if number.is_i64() {
                    false
                } else {
                    number.as_f64().is_some_and(|number| number > 0.)
                }
            }
            _ => false,
        },
        "maximum" | "exclusiveMaximum" | "minimum" | "exclusiveMinimum" => value.is_number(),
        "maxLength" | "minLength" | "maxItems" | "minItems" | "maxContains" | "minContains"
        | "maxProperties" | "minProperties" => is_count(value),
        "pattern" => value.is_string(),
        "uniqueItems" | "deprecated" | "readOnly" | "writeOnly" => value.is_boolean(),
        "required" => is_string_array(value),
        "dependentRequired" => value
            .as_object()
            .is_some_and(|dependencies| dependencies.values().all(is_string_array)),
        _ => true,
    }
}

fn is_simple_type(value: &JsonValue) -> bool {
    value
        .as_str()
        .is_some_and(|name| SIMPLE_TYPES.contains(&name))
}

/// The root keywords [`root_follows_the_draft_meta_schema`] reads, for the tests that hold it
/// to the validator.
#[cfg(test)]
pub(super) fn read_root_keywords() -> impl Iterator<Item = &'static str> {
    [
        "$id",
        "$ref",
        "$dynamicRef",
        "$recursiveRef",
        "$schema",
        "$anchor",
        "$dynamicAnchor",
        "$recursiveAnchor",
        "$vocabulary",
        "$comment",
        "title",
        "description",
        "format",
        "contentEncoding",
        "contentMediaType",
        "prefixItems",
        "allOf",
        "anyOf",
        "oneOf",
        "$defs",
        "definitions",
        "dependencies",
        "properties",
        "patternProperties",
        "dependentSchemas",
        "type",
        "enum",
        "examples",
        "multipleOf",
        "maximum",
        "exclusiveMaximum",
        "minimum",
        "exclusiveMinimum",
        "maxLength",
        "minLength",
        "maxItems",
        "minItems",
        "maxContains",
        "minContains",
        "maxProperties",
        "minProperties",
        "pattern",
        "uniqueItems",
        "deprecated",
        "readOnly",
        "writeOnly",
        "required",
        "dependentRequired",
    ]
    .into_iter()
}
