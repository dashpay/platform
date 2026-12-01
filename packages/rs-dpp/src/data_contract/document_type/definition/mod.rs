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
//!   platform bincode configuration. A keyword left out takes one bit, and a definition has one
//!   form as bytes: a name is never written twice, an integer and a number are written one way
//!   ([`v0::support`]), and nesting is bounded ([`v0::nested`]). What does not decode does not
//!   encode either, and is neither read from a schema nor written as one.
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
#[cfg(feature = "json-conversion")]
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
#[cfg(feature = "json-conversion")]
use std::collections::BTreeMap;
use v0::property::Property;
use v0::support::SortedMap;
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
    V0(SortedMap<Property>),
}

/// The error of a schema that does not read as a definition.
#[cfg(feature = "json-conversion")]
fn shape_error(what: &str, error: impl std::fmt::Display) -> ProtocolError {
    ProtocolError::DataContractError(DataContractError::InvalidContractStructure(format!(
        "{what} does not read as a typed definition: {error}"
    )))
}

/// `schema` as the JSON a definition is read from. Refused when it nests deeper than a schema
/// `platform_version` registers may (`max_depth`), checked first and without recursion, so that
/// nothing after it recurses deeper than that; and when an object of it names a key twice,
/// which JSON would read as its last entry alone.
#[cfg(feature = "json-conversion")]
fn definition_json(
    what: &str,
    schema: &Value,
    platform_version: &PlatformVersion,
) -> Result<serde_json::Value, ProtocolError> {
    let max_depth = usize::from(
        platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .schema
            .max_depth,
    );
    if let Some(depth) = schema.first_depth_exceeding(max_depth) {
        return Err(shape_error(
            what,
            format!("it nests {depth} values deep, past the maximum of {max_depth}"),
        ));
    }
    if let Some(repeated) = schema.first_repeated_text_key() {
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
    /// grammar does not have, a keyword whose value is not of the kind it takes (a `null`
    /// where it takes none, a list where it takes an object), and a schema nested deeper than
    /// `platform_version` registers or than a definition holds
    /// ([`MAX_DEFINITION_DEPTH`](v0::nested::MAX_DEFINITION_DEPTH)).
    pub fn try_from_schema(
        schema: &Value,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let what = "the document schema";
        // Before the shorthands are expanded, which keeps the last of a repeated key
        definition_json(what, schema, platform_version)?;
        let expanded =
            DocumentType::expand_property_type_shorthands(schema, false, platform_version)?;
        let json = definition_json(what, expanded.as_ref().unwrap_or(schema), platform_version)?;
        DocumentTypeDefinitionV0::deserialize(json)
            .map(DocumentTypeDefinition::V0)
            .map_err(|error| shape_error(what, error))
    }

    /// The document schema the definition declares: every keyword it holds, written as a
    /// document schema writes it. Refuses a definition nested deeper than one holds.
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
            definition_json(
                &format!("the definition `{name}`"),
                schema,
                platform_version,
            )?;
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
                let json = definition_json(&what, schema, platform_version)?;
                Property::deserialize(json)
                    .map(|property| (name.clone(), property))
                    .map_err(|error| shape_error(&what, error))
            })
            .collect::<Result<BTreeMap<_, _>, _>>()
            .map(|definitions| SchemaDefinitions::V0(definitions.into()))
    }

    /// The `$defs` the definitions declare.
    pub fn to_schema_defs(&self) -> Result<BTreeMap<DefinitionName, Value>, ProtocolError> {
        match self {
            SchemaDefinitions::V0(definitions) => definitions
                .iter()
                .map(|(name, property)| {
                    definition_schema(&format!("the definition `{name}`"), property)
                        .map(|schema| (name.to_string(), schema))
                })
                .collect(),
        }
    }
}
