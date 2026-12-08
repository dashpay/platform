//! The stored form of what a document type's documents are checked against: the typed
//! validation schema (`ValidationSchema`) and the generation of the builder that built it, or
//! the refusal of the schema ([`StoredValidation`]).
//!
//! The schema is stored as the bytes of its encoding ([`StoredValidationSchema`]), decoded on
//! first use ([`EncodedValidationSchema`]): reading a contract back never builds the node tree
//! of a type whose documents it does not check, and a build without `validation`, which checks
//! none, reads past the bytes. The schemas `$ref`s reach are kept once each, in
//! [`StoredValidationSchema::nodes`], and every reference names its node by index, as the
//! built schema shares one node among the references that reach it.

use super::nested::Nested;
use super::property::StoredEncryptedFor;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_value::Value;
use std::collections::BTreeMap;
#[cfg(feature = "validation")]
use std::sync::Arc;

#[cfg(feature = "validation")]
use super::stored_error;
#[cfg(feature = "validation")]
use crate::data_contract::document_type::schema::validation_schema::{
    ArrayConstraints, FormatConstraints, JsonType, JsonTypes, NumberConstraints, ObjectConstraints,
    SchemaNode, StringConstraints, ValidationSchema, ValidatorFormat,
};
#[cfg(feature = "validation")]
use crate::data_contract::document_type::EncryptedFor;
#[cfg(feature = "validation")]
use crate::ProtocolError;
#[cfg(feature = "validation")]
use platform_serialization::PLATFORM_BINCODE_CONFIG;

/// What the version that stored a document type checks its documents against. Builder
/// generations are spelled as the integers they are today (`u16`), not as the
/// `FeatureVersion` alias: the stored form is frozen, so its layout must not follow a change to
/// that alias.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
pub(super) enum StoredValidation {
    /// That version selects no validation schema builder: the type's documents are refused.
    NoBuilder,
    /// Builder `generation` refused the schema: the type's documents are refused.
    Refused { generation: u16 },
    /// Builder `generation` built the validation schema; `schema` is its encoding
    /// ([`StoredValidationSchema`]).
    Built { generation: u16, schema: Vec<u8> },
}

/// `ValidationSchema`, as its encoding in [`StoredValidation::Built`] holds it.
#[derive(Debug, Clone, PartialEq, Encode, Decode, DecodeUntrusted)]
pub(super) struct StoredValidationSchema {
    root: StoredSchemaNode,
    nodes: Vec<StoredSchemaNode>,
    references: BTreeMap<String, u32>,
}

/// The encoding of a typed validation schema read back from generation 0 of the stored form,
/// kept as it was stored and decoded on first use. Shared, so a clone of the document type
/// holding it copies no bytes.
#[cfg(feature = "validation")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EncodedValidationSchema(Arc<[u8]>);

#[cfg(feature = "validation")]
impl EncodedValidationSchema {
    /// The encoding as stored.
    pub(super) fn new(bytes: Vec<u8>) -> Self {
        EncodedValidationSchema(bytes.into())
    }

    /// The bytes, to store again.
    pub(super) fn bytes(&self) -> &[u8] {
        &self.0
    }
}

#[cfg(feature = "validation")]
impl EncodedValidationSchema {
    /// `schema`, encoded.
    pub(crate) fn encode(schema: &ValidationSchema) -> Result<Self, ProtocolError> {
        bincode::encode_to_vec(StoredValidationSchema::new(schema), PLATFORM_BINCODE_CONFIG)
            .map(Self::new)
            .map_err(|e| ProtocolError::PlatformSerializationError(e.to_string()))
    }

    /// The validation schema, decoded with the untrusted decoder and its nesting bound. Refuses
    /// bytes left over after it and a reference to a node it does not hold.
    pub(crate) fn decode(&self) -> Result<ValidationSchema, ProtocolError> {
        let (stored, read) =
            bincode::borrow_decode_from_slice_untrusted::<StoredValidationSchema, _>(
                &self.0,
                PLATFORM_BINCODE_CONFIG,
            )
            .map_err(|e| stored_error(format!("validation schema does not decode: {e}")))?;
        if read != self.0.len() {
            return Err(stored_error(
                "bytes left over after its validation schema".to_string(),
            ));
        }
        stored.into_validation_schema()
    }
}

/// `SchemaNode`.
#[derive(Debug, Clone, PartialEq, Encode, Decode, DecodeUntrusted)]
pub(super) struct StoredSchemaNode {
    reference: Option<String>,
    types: Option<StoredJsonTypes>,
    enum_values: Option<Vec<Value>>,
    constant: Option<Value>,
    object: Option<StoredObjectConstraints>,
    array: Option<StoredArrayConstraints>,
    string: Option<StoredStringConstraints>,
    number: Option<StoredNumberConstraints>,
    format: Option<StoredFormatConstraints>,
}

/// `JsonTypes`.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
pub(super) enum StoredJsonTypes {
    One(StoredJsonType),
    AnyOf(Vec<StoredJsonType>),
}

/// `JsonType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
pub(super) enum StoredJsonType {
    Null,
    Boolean,
    Object,
    Array,
    Number,
    String,
    Integer,
    // The names of the integer types, which a schema writes from protocol version 16: added
    // after the JSON types, so what was stored before them decodes as it did
    U8,
    U16,
    U32,
    U64,
    I8,
    I16,
    I32,
    I64,
}

/// `ObjectConstraints`.
#[derive(Debug, Clone, PartialEq, Encode, Decode, DecodeUntrusted)]
pub(super) struct StoredObjectConstraints {
    properties: Option<Nested<Vec<(String, StoredSchemaNode)>>>,
    additional_properties: Option<bool>,
    required: Option<Vec<String>>,
    min_properties: Option<u64>,
    max_properties: Option<u64>,
    dependent_required: Option<BTreeMap<String, Vec<String>>>,
}

/// `ArrayConstraints`.
#[derive(Debug, Clone, PartialEq, Encode, Decode, DecodeUntrusted)]
pub(super) struct StoredArrayConstraints {
    items: Option<Box<Nested<StoredSchemaNode>>>,
    contains: Option<Box<Nested<StoredSchemaNode>>>,
    min_items: Option<u64>,
    max_items: Option<u64>,
    unique_items: Option<bool>,
    byte_array: bool,
}

/// `StringConstraints`.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
pub(super) struct StoredStringConstraints {
    min_length: Option<u64>,
    max_length: Option<u64>,
    max_bytes: Option<u64>,
    pattern: Option<String>,
}

/// `NumberConstraints`.
#[derive(Debug, Clone, PartialEq, Encode, Decode, DecodeUntrusted)]
pub(super) struct StoredNumberConstraints {
    minimum: Option<Value>,
    maximum: Option<Value>,
    exclusive_minimum: Option<Value>,
    exclusive_maximum: Option<Value>,
    multiple_of: Option<Value>,
}

/// `FormatConstraints`.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
pub(super) struct StoredFormatConstraints {
    format: Option<StoredValidatorFormat>,
    encrypted_for: Option<StoredEncryptedFor>,
}

/// `ValidatorFormat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
pub(super) enum StoredValidatorFormat {
    Date,
    DateTime,
    Email,
    Hostname,
    IdnEmail,
    Ipv4,
    Ipv6,
    Regex,
    Time,
    Uri,
}

#[cfg(feature = "validation")]
impl StoredJsonType {
    /// The type with the name of an integer type read as `integer`.
    fn with_integer_type_name_as_integer(self) -> Self {
        match self {
            StoredJsonType::U8
            | StoredJsonType::U16
            | StoredJsonType::U32
            | StoredJsonType::U64
            | StoredJsonType::I8
            | StoredJsonType::I16
            | StoredJsonType::I32
            | StoredJsonType::I64 => StoredJsonType::Integer,
            other => other,
        }
    }
}

#[cfg(feature = "validation")]
impl StoredSchemaNode {
    /// Reads each name of an integer type the node holds, at any depth, as `integer`.
    /// Recursive, one level per node, which a stored schema nests within its bound.
    fn read_integer_type_names_as_integer(&mut self) {
        match &mut self.types {
            Some(StoredJsonTypes::One(json_type)) => {
                *json_type = json_type.with_integer_type_name_as_integer()
            }
            Some(StoredJsonTypes::AnyOf(json_types)) => {
                for json_type in json_types.iter_mut() {
                    *json_type = json_type.with_integer_type_name_as_integer();
                }
            }
            None => {}
        }
        if let Some(object) = &mut self.object {
            for (_, member) in object
                .properties
                .iter_mut()
                .flat_map(|properties| properties.0.iter_mut())
            {
                member.read_integer_type_names_as_integer();
            }
        }
        if let Some(array) = &mut self.array {
            for below in [&mut array.items, &mut array.contains]
                .into_iter()
                .flatten()
            {
                below.0.read_integer_type_names_as_integer();
            }
        }
    }
}

#[cfg(feature = "validation")]
impl StoredValidation {
    /// This with each name of an integer type its validation schema holds (`u8` to `i64`)
    /// read as `integer`, the type a schema of protocol version 15 and below declares in its
    /// place, and with builder generation 1, which reads those names, read as generation 0,
    /// which builds the same of a schema that holds none. A form to compare, not one to
    /// store: it is what a document type whose properties name their integer types is
    /// checked against, without the range of each named type, which is the range the type is
    /// stored in.
    pub(super) fn with_integer_type_names_as_integer(self) -> Result<Self, ProtocolError> {
        let before_names = |generation: u16| if generation == 1 { 0 } else { generation };
        let (generation, schema) = match self {
            StoredValidation::Built { generation, schema } => (before_names(generation), schema),
            StoredValidation::Refused { generation } => {
                return Ok(StoredValidation::Refused {
                    generation: before_names(generation),
                })
            }
            other => return Ok(other),
        };
        let (mut stored, read) = bincode::borrow_decode_from_slice_untrusted::<
            StoredValidationSchema,
            _,
        >(&schema, PLATFORM_BINCODE_CONFIG)
        .map_err(|e| stored_error(format!("validation schema does not decode: {e}")))?;
        if read != schema.len() {
            return Err(stored_error(
                "bytes left over after its validation schema".to_string(),
            ));
        }
        stored.root.read_integer_type_names_as_integer();
        for node in stored.nodes.iter_mut() {
            node.read_integer_type_names_as_integer();
        }
        let schema = bincode::encode_to_vec(stored, PLATFORM_BINCODE_CONFIG)
            .map_err(|e| ProtocolError::PlatformSerializationError(e.to_string()))?;
        Ok(StoredValidation::Built { generation, schema })
    }
}

#[cfg(feature = "validation")]
impl StoredValidationSchema {
    /// `schema`, in its stored form.
    fn new(schema: &ValidationSchema) -> Self {
        let mut nodes = Vec::new();
        let mut indexes: BTreeMap<*const SchemaNode, u32> = BTreeMap::new();
        let references = schema
            .references
            .iter()
            .map(|(reference, node)| {
                let index = *indexes.entry(Arc::as_ptr(node)).or_insert_with(|| {
                    nodes.push(StoredSchemaNode::from(node.as_ref()));
                    // A schema holds far fewer than 2^32 nodes
                    (nodes.len() - 1) as u32
                });
                (reference.clone(), index)
            })
            .collect();
        StoredValidationSchema {
            root: StoredSchemaNode::from(&schema.root),
            nodes,
            references,
        }
    }

    /// The built schema. Refuses a reference to a node the stored form does not hold.
    fn into_validation_schema(self) -> Result<ValidationSchema, ProtocolError> {
        let StoredValidationSchema {
            root,
            nodes,
            references,
        } = self;
        let nodes: Vec<Arc<SchemaNode>> = nodes
            .into_iter()
            .map(|node| Arc::new(node.into()))
            .collect();
        let references = references
            .into_iter()
            .map(|(reference, index)| {
                let node = nodes.get(index as usize).ok_or_else(|| {
                    stored_error(format!(
                        "reference {reference} names node {index}, which is not stored"
                    ))
                })?;
                Ok((reference, Arc::clone(node)))
            })
            .collect::<Result<_, ProtocolError>>()?;
        Ok(ValidationSchema {
            root: root.into(),
            references,
        })
    }
}

#[cfg(feature = "validation")]
impl From<&SchemaNode> for StoredSchemaNode {
    fn from(node: &SchemaNode) -> Self {
        let SchemaNode {
            reference,
            types,
            enum_values,
            constant,
            object,
            array,
            string,
            number,
            format,
        } = node;
        StoredSchemaNode {
            reference: reference.clone(),
            types: types.as_ref().map(|types| match types {
                JsonTypes::One(json_type) => StoredJsonTypes::One((*json_type).into()),
                JsonTypes::AnyOf(json_types) => StoredJsonTypes::AnyOf(
                    json_types
                        .iter()
                        .map(|json_type| (*json_type).into())
                        .collect(),
                ),
            }),
            enum_values: enum_values.clone(),
            constant: constant.clone(),
            object: object.as_deref().map(|object| StoredObjectConstraints {
                properties: object.properties.as_ref().map(|properties| {
                    Nested(
                        properties
                            .iter()
                            .map(|(name, node)| (name.clone(), StoredSchemaNode::from(node)))
                            .collect(),
                    )
                }),
                additional_properties: object.additional_properties,
                required: object.required.clone(),
                min_properties: object.min_properties,
                max_properties: object.max_properties,
                dependent_required: object.dependent_required.clone(),
            }),
            array: array.as_deref().map(|array| StoredArrayConstraints {
                items: array
                    .items
                    .as_deref()
                    .map(|node| Box::new(Nested(StoredSchemaNode::from(node)))),
                contains: array
                    .contains
                    .as_deref()
                    .map(|node| Box::new(Nested(StoredSchemaNode::from(node)))),
                min_items: array.min_items,
                max_items: array.max_items,
                unique_items: array.unique_items,
                byte_array: array.byte_array,
            }),
            string: string.as_deref().map(|string| StoredStringConstraints {
                min_length: string.min_length,
                max_length: string.max_length,
                max_bytes: string.max_bytes,
                pattern: string.pattern.clone(),
            }),
            number: number.as_deref().map(|number| StoredNumberConstraints {
                minimum: number.minimum.clone(),
                maximum: number.maximum.clone(),
                exclusive_minimum: number.exclusive_minimum.clone(),
                exclusive_maximum: number.exclusive_maximum.clone(),
                multiple_of: number.multiple_of.clone(),
            }),
            format: format.as_deref().map(|format| StoredFormatConstraints {
                format: format.format.map(Into::into),
                encrypted_for: format.encrypted_for.as_ref().map(StoredEncryptedFor::from),
            }),
        }
    }
}

#[cfg(feature = "validation")]
impl From<StoredSchemaNode> for SchemaNode {
    fn from(stored: StoredSchemaNode) -> Self {
        let StoredSchemaNode {
            reference,
            types,
            enum_values,
            constant,
            object,
            array,
            string,
            number,
            format,
        } = stored;
        SchemaNode {
            reference,
            types: types.map(|types| match types {
                StoredJsonTypes::One(json_type) => JsonTypes::One(json_type.into()),
                StoredJsonTypes::AnyOf(json_types) => {
                    JsonTypes::AnyOf(json_types.into_iter().map(Into::into).collect())
                }
            }),
            enum_values,
            constant,
            object: object.map(|object| {
                Box::new(ObjectConstraints {
                    properties: object.properties.map(|properties| {
                        properties
                            .0
                            .into_iter()
                            .map(|(name, node)| (name, SchemaNode::from(node)))
                            .collect()
                    }),
                    additional_properties: object.additional_properties,
                    required: object.required,
                    min_properties: object.min_properties,
                    max_properties: object.max_properties,
                    dependent_required: object.dependent_required,
                })
            }),
            array: array.map(|array| {
                Box::new(ArrayConstraints {
                    items: array.items.map(|node| Box::new(SchemaNode::from(node.0))),
                    contains: array
                        .contains
                        .map(|node| Box::new(SchemaNode::from(node.0))),
                    min_items: array.min_items,
                    max_items: array.max_items,
                    unique_items: array.unique_items,
                    byte_array: array.byte_array,
                })
            }),
            string: string.map(|string| {
                Box::new(StringConstraints {
                    min_length: string.min_length,
                    max_length: string.max_length,
                    max_bytes: string.max_bytes,
                    pattern: string.pattern,
                })
            }),
            number: number.map(|number| {
                Box::new(NumberConstraints {
                    minimum: number.minimum,
                    maximum: number.maximum,
                    exclusive_minimum: number.exclusive_minimum,
                    exclusive_maximum: number.exclusive_maximum,
                    multiple_of: number.multiple_of,
                })
            }),
            format: format.map(|format| {
                Box::new(FormatConstraints {
                    format: format.format.map(Into::into),
                    encrypted_for: format.encrypted_for.map(EncryptedFor::from),
                })
            }),
        }
    }
}

#[cfg(feature = "validation")]
impl From<JsonType> for StoredJsonType {
    fn from(json_type: JsonType) -> Self {
        match json_type {
            JsonType::Null => StoredJsonType::Null,
            JsonType::Boolean => StoredJsonType::Boolean,
            JsonType::Object => StoredJsonType::Object,
            JsonType::Array => StoredJsonType::Array,
            JsonType::Number => StoredJsonType::Number,
            JsonType::String => StoredJsonType::String,
            JsonType::Integer => StoredJsonType::Integer,
            JsonType::U8 => StoredJsonType::U8,
            JsonType::U16 => StoredJsonType::U16,
            JsonType::U32 => StoredJsonType::U32,
            JsonType::U64 => StoredJsonType::U64,
            JsonType::I8 => StoredJsonType::I8,
            JsonType::I16 => StoredJsonType::I16,
            JsonType::I32 => StoredJsonType::I32,
            JsonType::I64 => StoredJsonType::I64,
        }
    }
}

#[cfg(feature = "validation")]
impl From<StoredJsonType> for JsonType {
    fn from(stored: StoredJsonType) -> Self {
        match stored {
            StoredJsonType::Null => JsonType::Null,
            StoredJsonType::Boolean => JsonType::Boolean,
            StoredJsonType::Object => JsonType::Object,
            StoredJsonType::Array => JsonType::Array,
            StoredJsonType::Number => JsonType::Number,
            StoredJsonType::String => JsonType::String,
            StoredJsonType::Integer => JsonType::Integer,
            StoredJsonType::U8 => JsonType::U8,
            StoredJsonType::U16 => JsonType::U16,
            StoredJsonType::U32 => JsonType::U32,
            StoredJsonType::U64 => JsonType::U64,
            StoredJsonType::I8 => JsonType::I8,
            StoredJsonType::I16 => JsonType::I16,
            StoredJsonType::I32 => JsonType::I32,
            StoredJsonType::I64 => JsonType::I64,
        }
    }
}

#[cfg(feature = "validation")]
impl From<ValidatorFormat> for StoredValidatorFormat {
    fn from(format: ValidatorFormat) -> Self {
        match format {
            ValidatorFormat::Date => StoredValidatorFormat::Date,
            ValidatorFormat::DateTime => StoredValidatorFormat::DateTime,
            ValidatorFormat::Email => StoredValidatorFormat::Email,
            ValidatorFormat::Hostname => StoredValidatorFormat::Hostname,
            ValidatorFormat::IdnEmail => StoredValidatorFormat::IdnEmail,
            ValidatorFormat::Ipv4 => StoredValidatorFormat::Ipv4,
            ValidatorFormat::Ipv6 => StoredValidatorFormat::Ipv6,
            ValidatorFormat::Regex => StoredValidatorFormat::Regex,
            ValidatorFormat::Time => StoredValidatorFormat::Time,
            ValidatorFormat::Uri => StoredValidatorFormat::Uri,
        }
    }
}

#[cfg(feature = "validation")]
impl From<StoredValidatorFormat> for ValidatorFormat {
    fn from(stored: StoredValidatorFormat) -> Self {
        match stored {
            StoredValidatorFormat::Date => ValidatorFormat::Date,
            StoredValidatorFormat::DateTime => ValidatorFormat::DateTime,
            StoredValidatorFormat::Email => ValidatorFormat::Email,
            StoredValidatorFormat::Hostname => ValidatorFormat::Hostname,
            StoredValidatorFormat::IdnEmail => ValidatorFormat::IdnEmail,
            StoredValidatorFormat::Ipv4 => ValidatorFormat::Ipv4,
            StoredValidatorFormat::Ipv6 => ValidatorFormat::Ipv6,
            StoredValidatorFormat::Regex => ValidatorFormat::Regex,
            StoredValidatorFormat::Time => ValidatorFormat::Time,
            StoredValidatorFormat::Uri => ValidatorFormat::Uri,
        }
    }
}
