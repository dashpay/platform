//! A property of a document type: what a value of it may be, how it is stored, and what it is
//! tied to. One struct holds every keyword a property, an element of a typed array or a
//! `contains` may carry; which of them go together is a rule of the document type, not of this
//! shape.

use super::keywords::keywords;
use super::nested::Nested;
use super::reference::Reference;
use super::support::{Always, Finite, Negative, Number, OrderedMap};
use bincode::{Decode, DecodeUntrusted, Encode};
use serde::{Deserialize, Serialize};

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

/// The value of `type`: one kind of value, or a list of kinds, any of which a value may be.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[serde(untagged)]
pub enum ValueTypes {
    /// One kind.
    One(ValueType),
    /// Any of several kinds.
    AnyOf(Vec<ValueType>),
}

/// A kind of value.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted,
)]
#[serde(rename_all = "camelCase")]
pub enum ValueType {
    /// Text.
    String,
    /// A whole number.
    Integer,
    /// A number.
    Number,
    /// `true` or `false`.
    Boolean,
    /// A list: bytes, or the elements of a typed array.
    Array,
    /// A group of named members.
    Object,
    /// Nothing.
    Null,
}

/// A named format a string follows.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted,
)]
pub enum Format {
    /// A calendar date.
    #[serde(rename = "date")]
    Date,
    /// A date and a time.
    #[serde(rename = "date-time")]
    DateTime,
    /// An email address.
    #[serde(rename = "email")]
    Email,
    /// A host name.
    #[serde(rename = "hostname")]
    Hostname,
    /// An email address that may hold characters beyond ASCII.
    #[serde(rename = "idn-email")]
    IdnEmail,
    /// An IPv4 address.
    #[serde(rename = "ipv4")]
    Ipv4,
    /// An IPv6 address.
    #[serde(rename = "ipv6")]
    Ipv6,
    /// A regular expression.
    #[serde(rename = "regex")]
    Regex,
    /// A time of day.
    #[serde(rename = "time")]
    Time,
    /// A URI.
    #[serde(rename = "uri")]
    Uri,
}

/// A value written out in a definition: a member of an `enum`, a `const`, an example.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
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

/// A function the platform generates a value with.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted,
)]
pub enum SystemFunction {
    /// The text in camel case.
    #[serde(rename = "sys.stringTransformations.camelCase")]
    CamelCase,
    /// The text with its first letter in upper case.
    #[serde(rename = "sys.stringTransformations.capitalize")]
    Capitalize,
    /// The text in lower case with the letters that look alike made one.
    #[serde(rename = "sys.stringTransformations.homographSafeASCII")]
    HomographSafeAscii,
    /// The text in lower case.
    #[serde(rename = "sys.stringTransformations.lowercase")]
    Lowercase,
    /// The text in snake case.
    #[serde(rename = "sys.stringTransformations.snakeCase")]
    SnakeCase,
    /// The text in upper case.
    #[serde(rename = "sys.stringTransformations.uppercase")]
    Uppercase,
    /// The decimals of the token a property names.
    #[serde(rename = "sys.tokens.decimals")]
    TokenDecimals,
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

/// How bytes were encrypted.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted,
)]
pub enum EncryptionScheme {
    /// A key shared by ECDH over secp256k1, then AES-256 in CBC mode.
    #[serde(rename = "ecdh-secp256k1-aes256-cbc")]
    EcdhSecp256k1Aes256Cbc,
}
