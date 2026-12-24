#[cfg(all(feature = "validation", not(feature = "legacy-schema-validation")))]
use crate::ProtocolError;
use platform_value::Value;

pub mod allowed_top_level_properties;

pub(in crate::data_contract::document_type) mod enrich_with_base_schema;

mod expand_property_type_shorthands;

mod find_identifier_and_binary_paths;

mod name_integer_types;

mod definitions_root;
pub(crate) use definitions_root::*;

mod member_position_order;
pub use member_position_order::*;

#[cfg(feature = "validation-schema")]
pub mod validation_schema;

#[cfg(feature = "legacy-schema-validation")]
pub(crate) mod legacy_schema;

/// The error of a schema check of protocol versions 1 to 14 asked of a build without the
/// `legacy-schema-validation` feature, as a client's is: `asked` is what was asked for. Those
/// versions held a document type's schema and its documents to JSON Schema
/// (`legacy_schema`), which only a node needs, to decide and to replay their blocks: such a
/// build gives no verdict on either there, and says so rather than pass what it did not
/// check.
#[cfg(all(feature = "validation", not(feature = "legacy-schema-validation")))]
pub(crate) fn legacy_schema_check_not_built(asked: &str) -> ProtocolError {
    ProtocolError::NotSupported(format!(
        "{asked} at protocol versions 1 to 14 is not built in: it needs dpp's \
         `legacy-schema-validation` feature, which a node builds with"
    ))
}

#[cfg(feature = "validation")]
mod recursive_schema_validator;

#[cfg(feature = "validation")]
pub use recursive_schema_validator::*;

// With `json-conversion` too: a reader of a contract stored as typed definitions, which a
// build with that feature builds, walks the definitions first
// (`DataContractInSerializationFormat::first_definition_depth_error`)
#[cfg(any(feature = "validation", feature = "json-conversion"))]
mod validate_max_depth;

#[cfg(feature = "validation")]
mod validate_schema_compatibility;
#[cfg(feature = "validation")]
pub use validate_schema_compatibility::*;

#[cfg(any(feature = "validation", feature = "json-conversion"))]
pub use validate_max_depth::*;

/// The value of the last `key` entry of `map`, the entry every other reader of a property
/// schema takes (the parser's string map and the JSON the meta-schema and the validator read
/// both keep the last of a repeated key). `expand_property_type_shorthands` v0, which
/// protocol versions 14 and 15 select, reads through this, so its result is consensus
/// behavior: a reader that needs another rule must use a new helper.
pub(crate) fn last_value<'a>(map: &'a [(Value, Value)], key: &str) -> Option<&'a Value> {
    map.iter()
        .rev()
        .find(|(entry_key, _)| entry_key.as_text() == Some(key))
        .map(|(_, value)| value)
}
