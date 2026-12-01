//! A document type as its author declares it, typed: its properties, indexes, flags, rules and
//! references, and nothing a node derives from them.
//!
//! An author writes a document type as a document schema, a JSON object. A
//! [`DocumentTypeDefinition`] holds the same declaration with one typed field per keyword, so
//! that it can be carried and compared without the JSON it came from:
//!
//! * [`DocumentTypeDefinition::try_from_schema`] reads a document schema into it. This is the
//!   translation a client does. It holds a schema to the shape of the grammar only: every
//!   keyword it knows, each with a value of the kind the keyword takes. Whether the document
//!   type the keywords describe is one a network admits is not decided here.
//! * [`DocumentTypeDefinition::to_schema`] writes the document schema back, keyword for
//!   keyword.
//! * Its bytes ([`PlatformSerializable`], [`PlatformDeserializableUntrusted`]) are those of the
//!   platform bincode configuration. A keyword left out takes one bit, a name is never written
//!   twice, and nesting is bounded when decoding ([`v0::nested`]).
//!
//! The definition says only what the author wrote. It keeps the order of every map of names, a
//! property's `position`, and each keyword as it was given, defaults not filled in: two
//! definitions are equal exactly when they declare the same keywords with the same values.
//!
//! The form carries its own generation: the variant decides how it is read, whatever version
//! reads it. Generation 0 is in [`v0`]. No protocol version selects a definition yet: document
//! types are still registered from their schemas.

pub mod v0;

#[cfg(feature = "json-conversion")]
use crate::data_contract::document_type::DocumentType;
#[cfg(feature = "json-conversion")]
use crate::data_contract::errors::DataContractError;
use crate::data_contract::DefinitionName;
#[cfg(doc)]
use crate::serialization::{PlatformDeserializableUntrusted, PlatformSerializable};
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use derive_more::From;
use platform_serialization_derive::{PlatformDeserializeUntrusted, PlatformSerialize};
#[cfg(feature = "json-conversion")]
use platform_value::Value;
#[cfg(feature = "json-conversion")]
use platform_version::version::PlatformVersion;
#[cfg(feature = "json-conversion")]
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
#[cfg(feature = "json-conversion")]
use std::collections::BTreeSet;
use v0::property::Property;
pub use v0::DocumentTypeDefinitionV0;

/// A document type as its author declares it. See the module documentation.
#[derive(
    Debug,
    Clone,
    PartialEq,
    Encode,
    Decode,
    DecodeUntrusted,
    From,
    PlatformSerialize,
    PlatformDeserializeUntrusted,
)]
#[platform_serialize(unversioned)]
pub enum DocumentTypeDefinition {
    /// Generation 0.
    V0(DocumentTypeDefinitionV0),
}

/// The definitions of a contract (`$defs`) as their author declares them: the property schemas
/// its document types refer to by name.
#[derive(
    Debug,
    Clone,
    PartialEq,
    Encode,
    Decode,
    DecodeUntrusted,
    From,
    PlatformSerialize,
    PlatformDeserializeUntrusted,
)]
#[platform_serialize(unversioned)]
pub enum SchemaDefinitions {
    /// Generation 0.
    V0(BTreeMap<DefinitionName, Property>),
}

/// The error of a schema that does not read as a definition.
#[cfg(feature = "json-conversion")]
fn shape_error(what: &str, error: impl std::fmt::Display) -> ProtocolError {
    ProtocolError::DataContractError(DataContractError::InvalidContractStructure(format!(
        "{what} does not read as a typed definition: {error}"
    )))
}

/// The first key an object of `value`, or of anything it holds, names more than once.
#[cfg(feature = "json-conversion")]
fn first_repeated_key(value: &Value) -> Option<&str> {
    match value {
        Value::Map(map) => {
            let mut names = BTreeSet::new();
            for (key, entry) in map {
                if let Some(name) = key.as_text() {
                    if !names.insert(name) {
                        return Some(name);
                    }
                }
                if let Some(repeated) = first_repeated_key(entry) {
                    return Some(repeated);
                }
            }
            None
        }
        Value::Array(entries) => entries.iter().find_map(first_repeated_key),
        _ => None,
    }
}

/// `schema` as the JSON a definition is read from: refused when an object of it names a key
/// twice, which JSON would read as its last entry alone.
#[cfg(feature = "json-conversion")]
fn definition_json(what: &str, schema: &Value) -> Result<serde_json::Value, ProtocolError> {
    if let Some(repeated) = first_repeated_key(schema) {
        return Err(shape_error(
            what,
            format!("it declares `{repeated}` more than once in one object"),
        ));
    }
    schema
        .try_to_validating_json()
        .map_err(|error| shape_error(what, error))
}

/// `definition` as the schema it was read from.
#[cfg(feature = "json-conversion")]
fn definition_schema<T: Serialize>(what: &str, definition: &T) -> Result<Value, ProtocolError> {
    serde_json::to_value(definition)
        .map(Value::from)
        .map_err(|error| {
            ProtocolError::DataContractError(DataContractError::InvalidContractStructure(format!(
                "{what} does not write as a schema: {error}"
            )))
        })
}

#[cfg(feature = "json-conversion")]
impl DocumentTypeDefinition {
    /// The definition of the document type `schema` declares, a document schema as a contract
    /// holds it: without `$schema` and without the contract's `$defs`.
    ///
    /// The property type shorthands `platform_version` reads (`"type": "identifier"`,
    /// `"type": "bytes"` with a `size`) are written out in the definition as the byte arrays
    /// they stand for. Refuses a schema that names a key twice in one object, a keyword the
    /// grammar does not have, and a keyword whose value is not of the kind it takes.
    pub fn try_from_schema(
        schema: &Value,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let what = "the document schema";
        // Before the shorthands are expanded, which keeps the last of a repeated key
        definition_json(what, schema)?;
        let expanded =
            DocumentType::expand_property_type_shorthands(schema, false, platform_version)?;
        let json = definition_json(what, expanded.as_ref().unwrap_or(schema))?;
        DocumentTypeDefinitionV0::deserialize(json)
            .map(DocumentTypeDefinition::V0)
            .map_err(|error| shape_error(what, error))
    }

    /// The document schema the definition declares: every keyword it holds, written as a
    /// document schema writes it.
    pub fn to_schema(&self) -> Result<Value, ProtocolError> {
        match self {
            DocumentTypeDefinition::V0(v0) => definition_schema("the definition", v0),
        }
    }
}

#[cfg(feature = "json-conversion")]
impl SchemaDefinitions {
    /// The definitions `schema_defs` declares, a contract's `$defs`, read as
    /// [`DocumentTypeDefinition::try_from_schema`] reads a document schema.
    pub fn try_from_schema_defs(
        schema_defs: &BTreeMap<DefinitionName, Value>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        for (name, schema) in schema_defs {
            definition_json(&format!("the definition `{name}`"), schema)?;
        }
        let expanded = DocumentType::expand_schema_defs_property_type_shorthands(
            schema_defs,
            false,
            platform_version,
        )?;
        expanded
            .as_ref()
            .unwrap_or(schema_defs)
            .iter()
            .map(|(name, schema)| {
                let what = format!("the definition `{name}`");
                let json = definition_json(&what, schema)?;
                Property::deserialize(json)
                    .map(|property| (name.clone(), property))
                    .map_err(|error| shape_error(&what, error))
            })
            .collect::<Result<_, _>>()
            .map(SchemaDefinitions::V0)
    }

    /// The `$defs` the definitions declare.
    pub fn to_schema_defs(&self) -> Result<BTreeMap<DefinitionName, Value>, ProtocolError> {
        match self {
            SchemaDefinitions::V0(definitions) => definitions
                .iter()
                .map(|(name, property)| {
                    definition_schema(&format!("the definition `{name}`"), property)
                        .map(|schema| (name.clone(), schema))
                })
                .collect(),
        }
    }
}
