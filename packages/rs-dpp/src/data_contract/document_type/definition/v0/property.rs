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
        /// A whole number.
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
    }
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
