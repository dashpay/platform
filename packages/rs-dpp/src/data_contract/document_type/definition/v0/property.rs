//! A property of a document type: what a value of it may be, how it is stored, and what it is
//! tied to. One struct holds every keyword a property, an element of a typed array or a
//! `contains` may carry; which of them go together is a rule of the document type, not of this
//! shape.

use super::keywords::keywords;
use super::nested::Nested;
use super::reference::Reference;
use super::shapes::{names, shapes};
use super::support::{Always, Finite, Negative, Number, OrderedMap};
use crate::data_contract::errors::DataContractError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_value::Value;
use platform_version::version::feature_initial_protocol_versions::{
    CONTRACT_DEFINITIONS_INITIAL_PROTOCOL_VERSION, RANDOM_GENERATED_FROM_INITIAL_PROTOCOL_VERSION,
};
use platform_version::version::ProtocolVersion;
use serde::de::value::{MapAccessDeserializer, SeqAccessDeserializer};
use serde::de::{MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use std::fmt;

keywords! {
    /// The keywords of a property.
    pub struct Property {
        /// What kind of value the property holds.
        "type" => value_type: ValueTypes,
        /// The property's place among the properties of its document type or its object.
        "position" => position: u64,
        /// The most characters a string may hold.
        "maxLength" => max_length: u64,
        /// The fewest characters a string may hold.
        "minLength" => min_length: u64,
        /// The array holds bytes.
        "byteArray" => byte_array: Always,
        /// The fewest elements an array may hold.
        "minItems" => min_items: u64,
        /// The most elements an array may hold.
        "maxItems" => max_items: u64,
        /// What a byte array holds: `application/x.dash.dpp.identifier` makes it an identifier.
        "contentMediaType" => content_media_type: String,
        /// The members of an object, in the order it stores them.
        "properties" => properties: OrderedMap<Nested<Property>>,
        /// The members an object must hold.
        "required" => required: Vec<String>,
        /// Whether an object may hold members it does not declare. An object of a document
        /// may not; a schema only `contains` reads may say either.
        "additionalProperties" => additional_properties: bool,
        /// The regular expression a string must match.
        "pattern" => pattern: String,
        /// The named format a string must follow.
        "format" => format: Format,
        /// The least a number may be.
        "minimum" => minimum: Number,
        /// The most a number may be.
        "maximum" => maximum: Number,
        /// The values the property may take.
        "enum" => allowed_values: Vec<Literal>,
        /// What each element of a typed array is.
        "items" => items: Box<Nested<Property>>,
        /// A definition of the contract the property is read from, in place of its own keywords:
        /// `#/$defs/<name>`.
        "$ref" => reference: String,
        /// What a value of the property is for.
        "description" => description: String,
        /// The most bytes a string may take.
        "maxBytes" => max_bytes: u16,
        /// What the value names: an identity, a contract, a token, a key or a document.
        "refersTo" => refers_to: Box<Nested<Reference>>,
        /// The identifier the value must differ from: a property, or `$ownerId`.
        "distinctFrom" => distinct_from: String,
        /// The contract version from which the property is required.
        "requiredSince" => required_since: u32,
        /// The function that generates the value, and the properties it reads.
        "generatedFrom" => generated_from: GeneratedFrom,
        /// How the bytes were encrypted, and for whom.
        "encryptedFor" => encrypted_for: EncryptedFor,
        /// Whether the elements of an array must all differ.
        "uniqueItems" => unique_items: bool,
        /// A schema at least one element of an array must match.
        "contains" => contains: Box<Nested<Property>>,
        /// The one value the property may take, which may be `null`.
        "const" => constant: Literal,
        /// The bound a number must stay below.
        "exclusiveMaximum" => exclusive_maximum: Number,
        /// The bound a number must stay above.
        "exclusiveMinimum" => exclusive_minimum: Number,
        /// What a number must be a multiple of.
        "multipleOf" => multiple_of: Number,
        /// The most members an object may hold.
        "maxProperties" => max_properties: u64,
        /// The fewest members an object may hold.
        "minProperties" => min_properties: u64,
        /// The members an object must hold when it holds another.
        "dependentRequired" => dependent_required: OrderedMap<Vec<String>>,
        /// Values the author gives as examples.
        "examples" => examples: Vec<Literal>,
        /// A note of the author's.
        "$comment" => comment: String,
        /// A name the author gives the property's schema.
        "$id" => id: String,
    }
}

/// What a `$ref` of a definition starts with: it names a definition of the contract.
pub(crate) const DEFINITIONS_POINTER: &str = "#/$defs/";

/// The name of the contract's definition the `$ref` `reference` of a document type definition
/// names: `#/$defs/<name>`, `<name>` of 1 to 64 ASCII letters, digits and underscores. `None`
/// for any other `$ref`, which a definition may not hold: a `$ref` of a definition names one of
/// the contract's definitions and nothing else.
pub(crate) fn referred_definition_name(reference: &str) -> Option<&str> {
    reference.strip_prefix(DEFINITIONS_POINTER).filter(|name| {
        (1..=64).contains(&name.len())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// The refusal of `reference`, a `$ref` of a document type definition that does not name a
/// definition of the contract ([`referred_definition_name`]).
pub(crate) fn names_no_definition(reference: &str) -> DataContractError {
    DataContractError::InvalidContractStructure(format!(
        "`$ref` `{reference}` does not name a definition of the contract \
         (`{DEFINITIONS_POINTER}<name>`), the only schema a `$ref` of a document type \
         definition may name"
    ))
}

shapes! {
    /// The value of `type`: one kind of value, or a list of kinds, any of which a value may be.
    "a kind of value or a list of them"
    pub enum ValueTypes {
        /// One kind.
        str => One(ValueType),
        /// Any of several kinds.
        seq => AnyOf(Vec<ValueType>),
    }
}

names! {
    /// A kind of value.
    pub enum ValueType {
        /// Text.
        "string" => String,
        /// A whole number, with no type it is stored as: written only where nothing is
        /// stored, inside a `contains`. A property names its integer type (`u8` to `i64`).
        "integer" => Integer,
        /// A number.
        "number" => Number,
        /// `true` or `false`.
        "boolean" => Boolean,
        /// A list: bytes, or the elements of a typed array.
        "array" => Array,
        /// A group of named members.
        "object" => Object,
        /// Nothing.
        "null" => Null,
        /// A whole number stored in one byte, from 0 to 255.
        "u8" => U8,
        /// A whole number stored in two bytes, from 0 to 65,535.
        "u16" => U16,
        /// A whole number stored in four bytes, from 0 to 4,294,967,295.
        "u32" => U32,
        /// A whole number stored in eight bytes, from 0 to 18,446,744,073,709,551,615.
        "u64" => U64,
        /// A whole number stored in one byte, from -128 to 127.
        "i8" => I8,
        /// A whole number stored in two bytes, from -32,768 to 32,767.
        "i16" => I16,
        /// A whole number stored in four bytes, from -2,147,483,648 to 2,147,483,647.
        "i32" => I32,
        /// A whole number stored in eight bytes, from -9,223,372,036,854,775,808 to
        /// 9,223,372,036,854,775,807.
        "i64" => I64,
    }
}

impl ValueType {
    /// The integer types a property names, narrowest first, the unsigned before the signed.
    pub const INTEGER_TYPES: [ValueType; 8] = [
        ValueType::U8,
        ValueType::U16,
        ValueType::U32,
        ValueType::U64,
        ValueType::I8,
        ValueType::I16,
        ValueType::I32,
        ValueType::I64,
    ];

    /// The least and the most a value of the integer type the kind names may be. `None` for a
    /// kind that names none: `integer` among them, which says a whole number and no type it
    /// is stored as, and so is written only where nothing is stored, inside a `contains`.
    pub fn integer_range(self) -> Option<(i128, i128)> {
        let range = |least: i128, most: i128| Some((least, most));
        match self {
            ValueType::U8 => range(u8::MIN.into(), u8::MAX.into()),
            ValueType::U16 => range(u16::MIN.into(), u16::MAX.into()),
            ValueType::U32 => range(u32::MIN.into(), u32::MAX.into()),
            ValueType::U64 => range(u64::MIN.into(), u64::MAX.into()),
            ValueType::I8 => range(i8::MIN.into(), i8::MAX.into()),
            ValueType::I16 => range(i16::MIN.into(), i16::MAX.into()),
            ValueType::I32 => range(i32::MIN.into(), i32::MAX.into()),
            ValueType::I64 => range(i64::MIN.into(), i64::MAX.into()),
            ValueType::String
            | ValueType::Integer
            | ValueType::Number
            | ValueType::Boolean
            | ValueType::Array
            | ValueType::Object
            | ValueType::Null => None,
        }
    }

    /// Whether the kind names the integer type a value is stored as.
    pub fn names_an_integer_type(self) -> bool {
        self.integer_range().is_some()
    }

    /// Whether a value of the kind is a whole number: `integer`, or a named integer type.
    pub fn is_whole_number(self) -> bool {
        self == ValueType::Integer || self.names_an_integer_type()
    }

    /// Whether `number`, as a schema writes one, is a whole number inside the integer type the
    /// kind names: an integer, or a number written with a fraction of zero, which a schema's
    /// bound may be. `false` for a kind that names no integer type.
    pub(crate) fn holds_whole_number(self, number: &serde_json::Number) -> bool {
        let Some((least, most)) = self.integer_range() else {
            return false;
        };
        whole_number(number).is_some_and(|whole| (least..=most).contains(&whole))
    }

    /// The integer type, of those a property names, that `name` is: `None` for any other
    /// text, `integer` among them.
    pub fn integer_type_named(name: &str) -> Option<Self> {
        Self::INTEGER_TYPES
            .into_iter()
            .find(|integer_type| integer_type.name() == name)
    }

    /// What a refusal says of the integer type: its name and the range it holds.
    pub(crate) fn integer_type_description(self) -> String {
        match self.integer_range() {
            Some((least, most)) => format!("`{}`, from {least} to {most}", self.name()),
            None => format!("`{}`", self.name()),
        }
    }
}

/// `number` as the whole number it is, where it is one within the 64-bit integers a value
/// holds: an integer, or a number written with a fraction or an exponent (`5.0`, `1e3`)
/// whose fraction is zero and which a float holds exactly. `None` for any other number.
///
/// A float holds every whole number up to two to the 53rd power exactly, and past it only
/// some: `9223372036854775807.0` is read as two to the 63rd power, one more than was written.
/// A bound that large is written as the integer it is, which is read exactly.
pub(crate) fn whole_number(number: &serde_json::Number) -> Option<i128> {
    if let Some(unsigned) = number.as_u64() {
        return Some(i128::from(unsigned));
    }
    if let Some(signed) = number.as_i64() {
        return Some(i128::from(signed));
    }
    // Two to the 53rd power: a float holds every whole number up to it exactly
    const EXACT_IN_A_FLOAT: f64 = 9_007_199_254_740_992.0;
    let float = number.as_f64()?;
    (float.fract() == 0.0 && float.abs() <= EXACT_IN_A_FLOAT).then_some(float as i128)
}

names! {
    /// A named format a string follows.
    pub enum Format {
        /// A calendar date.
        "date" => Date,
        /// A date and a time.
        "date-time" => DateTime,
        /// An email address.
        "email" => Email,
        /// A host name.
        "hostname" => Hostname,
        /// An email address that may hold characters beyond ASCII.
        "idn-email" => IdnEmail,
        /// An IPv4 address.
        "ipv4" => Ipv4,
        /// An IPv6 address.
        "ipv6" => Ipv6,
        /// A regular expression.
        "regex" => Regex,
        /// A time of day.
        "time" => Time,
        /// A URI.
        "uri" => Uri,
    }
}

/// A value written out in a definition: a member of an `enum`, a `const`, an example.
#[derive(Debug, Clone, PartialEq, Serialize, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(test, derive(strum::VariantNames))]
#[serde(untagged)]
pub enum Literal {
    /// `null`.
    Null,
    /// `true` or `false`.
    Boolean(bool),
    /// An integer of zero or more.
    Unsigned(u64),
    /// An integer below zero.
    Signed(Negative),
    /// A number written with a fraction or an exponent.
    Float(Finite),
    /// A text.
    Text(String),
    /// A list.
    List(Vec<Nested<Literal>>),
    /// A group of named values.
    Map(OrderedMap<Nested<Literal>>),
}

impl Literal {
    /// The literal as the value a schema holds for it. Call it on a literal read from a schema
    /// or decoded, which nests within the bound of a definition.
    pub(crate) fn to_value(&self) -> Value {
        match self {
            Literal::Null => Value::Null,
            Literal::Boolean(boolean) => Value::Bool(*boolean),
            Literal::Unsigned(integer) => Value::U64(*integer),
            Literal::Signed(integer) => Value::I64(integer.get()),
            Literal::Float(number) => Value::Float(number.get()),
            Literal::Text(text) => Value::Text(text.clone()),
            Literal::List(members) => {
                Value::Array(members.iter().map(|member| member.0.to_value()).collect())
            }
            Literal::Map(entries) => Value::Map(
                entries
                    .iter()
                    .map(|(name, entry)| (Value::Text(name.to_string()), entry.0.to_value()))
                    .collect(),
            ),
        }
    }
}

impl<'de> Deserialize<'de> for Literal {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct LiteralVisitor;

        impl<'de> Visitor<'de> for LiteralVisitor {
            type Value = Literal;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("a JSON value")
            }

            fn visit_unit<E: serde::de::Error>(self) -> Result<Literal, E> {
                Ok(Literal::Null)
            }

            fn visit_bool<E: serde::de::Error>(self, flag: bool) -> Result<Literal, E> {
                Ok(Literal::Boolean(flag))
            }

            fn visit_u64<E: serde::de::Error>(self, integer: u64) -> Result<Literal, E> {
                Ok(Literal::Unsigned(integer))
            }

            fn visit_i64<E: serde::de::Error>(self, integer: i64) -> Result<Literal, E> {
                Ok(match Negative::new(integer) {
                    Some(negative) => Literal::Signed(negative),
                    None => Literal::Unsigned(integer.unsigned_abs()),
                })
            }

            fn visit_f64<E: serde::de::Error>(self, number: f64) -> Result<Literal, E> {
                Finite::new(number)
                    .map(Literal::Float)
                    .ok_or_else(|| E::custom(format!("{number} is not a finite number")))
            }

            fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<Literal, E> {
                Ok(Literal::Text(text.to_string()))
            }

            // A list and a group are read as they are visited, each value in them counted
            // against the nesting bound before it is entered
            fn visit_seq<A: SeqAccess<'de>>(self, access: A) -> Result<Literal, A::Error> {
                Vec::deserialize(SeqAccessDeserializer::new(access)).map(Literal::List)
            }

            fn visit_map<A: MapAccess<'de>>(self, access: A) -> Result<Literal, A::Error> {
                OrderedMap::deserialize(MapAccessDeserializer::new(access)).map(Literal::Map)
            }
        }

        deserializer.deserialize_any(LiteralVisitor)
    }
}

keywords! {
    /// `generatedFrom`: the platform sets the property's value itself.
    pub struct GeneratedFrom {
        always {
            /// The function that generates the value.
            "function" => function: SystemFunction,
            /// The properties the function reads.
            "params" => params: Vec<String>,
        }
    }
}

names! {
    /// A function the platform generates a value with.
    pub enum SystemFunction {
        /// The text in camel case.
        "sys.stringTransformations.camelCase" => CamelCase,
        /// The text with its first character in upper case and every other in lower case.
        "sys.stringTransformations.capitalize" => Capitalize,
        /// The text in lower case with the letters that look alike made one.
        "sys.stringTransformations.homographSafeASCII" => HomographSafeAscii,
        /// The text in lower case.
        "sys.stringTransformations.lowercase" => Lowercase,
        /// The text in snake case.
        "sys.stringTransformations.snakeCase" => SnakeCase,
        /// The text in upper case.
        "sys.stringTransformations.uppercase" => Uppercase,
        /// The decimals of the token a property names.
        "sys.tokens.decimals" => TokenDecimals,
        /// An integer the platform draws from the property's minimum to its maximum, out of
        /// the random beacon of the block that accepted the document. Available from protocol
        /// version 17 ([`SystemFunction::initial_protocol_version`]).
        "sys.random.uniform" => RandomUniform,
    }
}

impl SystemFunction {
    /// The protocol version the name is available from: the first that carries definitions for
    /// the names the grammar started with, and for a name appended later the version that
    /// introduced it. The match is exhaustive on purpose: a name appended later does not
    /// compile until it says when it starts.
    pub fn initial_protocol_version(&self) -> ProtocolVersion {
        match self {
            SystemFunction::CamelCase
            | SystemFunction::Capitalize
            | SystemFunction::HomographSafeAscii
            | SystemFunction::Lowercase
            | SystemFunction::SnakeCase
            | SystemFunction::Uppercase
            | SystemFunction::TokenDecimals => CONTRACT_DEFINITIONS_INITIAL_PROTOCOL_VERSION,
            SystemFunction::RandomUniform => RANDOM_GENERATED_FROM_INITIAL_PROTOCOL_VERSION,
        }
    }
}

impl Property {
    /// The first protocol version every keyword and name the property declares, those of the
    /// properties it holds (`properties`, `items`, `contains`) included, is available from.
    pub fn initial_protocol_version(&self) -> ProtocolVersion {
        let own = self.generated_from.as_ref().map_or(
            CONTRACT_DEFINITIONS_INITIAL_PROTOCOL_VERSION,
            |generated_from| generated_from.function.initial_protocol_version(),
        );
        let held = self
            .properties
            .iter()
            .flat_map(|properties| properties.iter().map(|(_, property)| &property.0))
            .chain(self.items.as_deref().map(|items| &items.0))
            .chain(self.contains.as_deref().map(|contains| &contains.0))
            .map(Property::initial_protocol_version);
        held.fold(own, ProtocolVersion::max)
    }
}

keywords! {
    /// `encryptedFor`: the bytes are ciphertext made for a recipient.
    pub struct EncryptedFor {
        always {
            /// Who can decrypt: a property holding an identity, or `$ownerId`.
            "recipient" => recipient: String,
            /// The property holding the id of the recipient's key.
            "recipientKey" => recipient_key: String,
            /// The property holding the id of the sender's key.
            "senderKey" => sender_key: String,
            /// How the bytes were encrypted.
            "scheme" => scheme: EncryptionScheme,
        }
    }
}

names! {
    /// How bytes were encrypted.
    pub enum EncryptionScheme {
        /// A key shared by ECDH over secp256k1, then AES-256 in CBC mode.
        "ecdh-secp256k1-aes256-cbc" => EcdhSecp256k1Aes256Cbc,
    }
}
