//! Splitting pasted or imported contract JSON into the sections a data
//! contract update takes (`IdentityWallet::preview_data_contract_update` and
//! `update_data_contract_with_signer`).
//!
//! Each section is returned as JSON text in source order. The order of an
//! object's members is part of a document type's schema (protocol version 15
//! refuses a reordering of a stored object's members), so a host must not
//! re-serialize a section through a JSON reader that sorts or loses keys.
//! This crate's `serde_json` keeps member order (`preserve_order`).

use crate::error::PlatformWalletError;

/// The sections of a contract update a piece of JSON supplies. A section
/// the source does not supply is `None`: the update keeps the live one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContractUpdateSource {
    /// Document schemas keyed by type name, as JSON text.
    pub documents: Option<String>,
    /// Token configurations keyed by position, as JSON text.
    pub tokens: Option<String>,
    /// Groups, as JSON text (an object keyed by position, or an array).
    pub groups: Option<String>,
    /// Keywords, as a JSON array.
    pub keywords: Option<String>,
    /// The description text (not JSON).
    pub description: Option<String>,
    /// The contract configuration, as JSON text.
    pub config: Option<String>,
    /// The source has a non-empty `schemaDefs` or `$defs` object. An update
    /// does not send shared definitions: Platform keeps the live ones.
    pub carries_shared_definitions: bool,
}

/// The section names an object is read for, in the order the error lists
/// them.
const SECTION_NAMES: [&str; 8] = [
    "documents",
    "documentSchemas",
    "tokens",
    "tokenSchemas",
    "groups",
    "keywords",
    "description",
    "config",
];

/// Split `text` into the sections of a contract update.
///
/// `text` must be a JSON object. Read are `documents` or `documentSchemas`,
/// `tokens` or `tokenSchemas`, `groups`, `keywords`, `description` and
/// `config`. Every other member (`id`, `ownerId`, `version`,
/// `$formatVersion`, `schemaDefs`, ...) is ignored, so an exported contract
/// splits as is. A `null` description or config is the same as none.
///
/// An object whose members all look like document type schemas (an object
/// with `properties`, or with `type` equal to `object`) is read as a bare
/// document schemas map first: a document type may be named `documents`,
/// `description` or `groups`, and reading such a name as a section would
/// unwrap or refuse it.
///
/// Every supplied section is returned as given, whatever it holds: a
/// malformed section reaches the update and is refused there, never dropped
/// here.
pub fn split_contract_update_source(
    text: &str,
) -> Result<ContractUpdateSource, PlatformWalletError> {
    let invalid = |message: String| PlatformWalletError::InvalidParameter(message);
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|_| invalid("The text is not JSON.".to_string()))?;
    let serde_json::Value::Object(object) = value else {
        return Err(invalid("The JSON is not an object.".to_string()));
    };

    let carries_shared_definitions = ["schemaDefs", "$defs"].iter().any(|key| {
        object
            .get(*key)
            .and_then(serde_json::Value::as_object)
            .is_some_and(|definitions| !definitions.is_empty())
    });

    let bare_schemas = !object.is_empty() && object.values().all(looks_like_document_schema);
    if bare_schemas {
        return Ok(ContractUpdateSource {
            documents: Some(serde_json::Value::Object(object).to_string()),
            carries_shared_definitions,
            ..Default::default()
        });
    }

    let section =
        |name: &str, alias: &str| -> Result<Option<&serde_json::Value>, PlatformWalletError> {
            match (object.get(name), object.get(alias)) {
                (Some(_), Some(_)) => Err(invalid(format!(
                    "The JSON has both `{name}` and `{alias}`; keep one."
                ))),
                (value, None) | (None, value) => Ok(value),
            }
        };
    let documents = section("documents", "documentSchemas")?;
    let tokens = section("tokens", "tokenSchemas")?;
    let groups = object.get("groups");
    let keywords = object.get("keywords");
    let description = object.get("description");
    let config = object.get("config").filter(|value| !value.is_null());

    if documents.is_none()
        && tokens.is_none()
        && groups.is_none()
        && keywords.is_none()
        && description.is_none()
        && config.is_none()
    {
        if object.is_empty() {
            return Err(invalid("The JSON object is empty.".to_string()));
        }
        let mut keys: Vec<&String> = object.keys().collect();
        keys.sort();
        return Err(invalid(format!(
            "No contract sections found ({}). Top-level keys: {}.",
            SECTION_NAMES.join(", "),
            keys.iter()
                .map(|key| key.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }

    let keywords = match keywords {
        None => None,
        Some(serde_json::Value::Array(items)) => {
            Some(serde_json::Value::Array(items.clone()).to_string())
        }
        Some(_) => return Err(invalid("`keywords` must be a JSON array.".to_string())),
    };
    let description = match description {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(text)) => Some(text.clone()),
        Some(_) => return Err(invalid("`description` must be a JSON string.".to_string())),
    };

    Ok(ContractUpdateSource {
        documents: documents.map(serde_json::Value::to_string),
        tokens: tokens.map(serde_json::Value::to_string),
        groups: groups.map(serde_json::Value::to_string),
        keywords,
        description,
        config: config.map(serde_json::Value::to_string),
        carries_shared_definitions,
    })
}

/// Whether `value` looks like a document type schema: an object with
/// `properties`, or with `type` equal to `object`.
fn looks_like_document_schema(value: &serde_json::Value) -> bool {
    let Some(schema) = value.as_object() else {
        return false;
    };
    schema.contains_key("properties")
        || schema.get("type").and_then(serde_json::Value::as_str) == Some("object")
}

#[cfg(test)]
mod tests;
