//! What a module declares about itself, for the build tool.
//!
//! The macros declare the common features. The builders of this module declare the rest: any
//! feature of Platform's document schema can be set by its own name, and Platform's validation
//! decides whether the result is a contract. Nothing here is checked twice, and nothing is
//! dropped.
//!
//! ```
//! use dash_sdk_contract::declare::{CollectionSpec, IndexSpec};
//! use dash_sdk_contract::prelude::*;
//!
//! #[persistent(collection = "bids", configure = configure)]
//! pub struct Bid {
//!     #[document_id]
//!     pub id: DocumentId,
//!     #[field(position = 0, min = 0, max = 4_000_000_000)]
//!     pub amount: u64,
//! }
//!
//! fn configure(bids: CollectionSpec) -> CollectionSpec {
//!     bids.option("ttl", "604800").index(
//!         IndexSpec::new("byAmount", &["amount"])
//!             .option("rangeCountable", "true")
//!             .option("countable", "\"countable\""),
//!     )
//! }
//! # fn main() {}
//! ```

use crate::identifier::TokenId;
use alloc::boxed::Box;
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use bincode::{DecodeUntrusted, Encode};
use dashvm_abi::manifest::{Callers, Deposits, TokenDeposits};
use dashvm_abi::predicate::DocumentAction;
use dashvm_abi::Id;

/// The prefix of the exports that declare something, in a module built to be described.
pub const EXPORT_PREFIX: &str = "describe.";

/// One declaration of a module.
#[derive(Clone, Debug, PartialEq, Encode, DecodeUntrusted)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub enum Declaration {
    /// A document type.
    Collection(CollectionSpec),
    /// An entry point.
    Entry(EntrySpec),
    /// A predicate.
    Predicate(PredicateSpec),
}

/// A document type.
#[derive(Clone, Debug, Default, PartialEq, Encode, DecodeUntrusted)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub struct CollectionSpec {
    /// Its name.
    pub name: String,
    /// Its properties.
    pub fields: Vec<FieldSpec>,
    /// Its indexes.
    pub indexes: Vec<IndexSpec>,
    /// The properties Platform fills in that every document has, like `$createdAt`.
    pub system_fields: Vec<String>,
    /// Everything else its schema says.
    pub options: Vec<SchemaOption>,
}

/// A property of a document type.
#[derive(Clone, Debug, PartialEq, Encode, DecodeUntrusted)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub struct FieldSpec {
    /// Its name.
    pub name: String,
    /// Its position, which never changes and is never used again.
    pub position: u32,
    /// Its type.
    pub ty: Type,
    /// Everything else its schema says.
    pub options: Vec<SchemaOption>,
}

/// An index of a document type.
#[derive(Clone, Debug, PartialEq, Encode, DecodeUntrusted)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub struct IndexSpec {
    /// Its name.
    pub name: String,
    /// The properties it sorts by.
    pub fields: Vec<String>,
    /// Everything else it says.
    pub options: Vec<SchemaOption>,
}

/// One entry of a JSON object, by the name Platform's schema gives it.
#[derive(Clone, Debug, PartialEq, Encode, DecodeUntrusted)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub struct SchemaOption {
    /// The key.
    pub name: String,
    /// The value, as JSON.
    pub json: String,
}

/// An entry point.
#[derive(Clone, Debug, PartialEq, Encode, DecodeUntrusted)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub struct EntrySpec {
    /// Its name, which is the function the module exports.
    pub name: String,
    /// Who may call it, or `None` if only the other modules of the version do.
    pub method: Option<MethodSpec>,
    /// Its arguments.
    pub arguments: Vec<ArgumentSpec>,
    /// What it returns.
    pub returns: Type,
    /// Whether it only reads.
    pub read_only: bool,
}

/// How a method is called from outside.
#[derive(Clone, Debug, PartialEq, Encode, DecodeUntrusted)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub struct MethodSpec {
    /// Who may call it.
    pub callers: Callers,
    /// What may be deposited with a call.
    pub deposits: Deposits,
    /// Whether it can be called while the contract has frozen itself.
    pub while_frozen: bool,
}

/// An argument of an entry point.
#[derive(Clone, Debug, PartialEq, Encode, DecodeUntrusted)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub struct ArgumentSpec {
    /// Its name.
    pub name: String,
    /// Its type.
    pub ty: Type,
}

/// A predicate.
#[derive(Clone, Debug, PartialEq, Encode, DecodeUntrusted)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub struct PredicateSpec {
    /// The function the module exports.
    pub export: String,
    /// The document type it guards.
    pub collection: String,
    /// The actions it guards.
    pub actions: Vec<DocumentAction>,
    /// The most computation units one answer may take.
    pub max_units: u64,
}

/// What a value is.
#[derive(Clone, Debug, PartialEq, Encode, DecodeUntrusted)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub enum Type {
    /// No value.
    Nothing,
    /// Any value.
    Any,
    /// A boolean.
    Bool,
    /// An integer.
    Integer {
        /// Whether it can be negative.
        signed: bool,
        /// How many bits it has.
        bits: u8,
    },
    /// A 64-bit float.
    Float,
    /// A string.
    Text,
    /// Bytes.
    Bytes {
        /// How many, if that is fixed.
        length: Option<u32>,
    },
    /// An identifier.
    Identifier,
    /// A list.
    List(Box<Type>),
    /// A value that may be missing.
    Optional(Box<Type>),
    /// An object.
    Object {
        /// The name of the type.
        name: String,
        /// Its fields, in order.
        fields: Vec<ObjectField>,
    },
    /// The name of one of several variants.
    Choice {
        /// The name of the type.
        name: String,
        /// The variants.
        variants: Vec<String>,
    },
}

/// A field of an object.
#[derive(Clone, Debug, PartialEq, Encode, DecodeUntrusted)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub struct ObjectField {
    /// Its name.
    pub name: String,
    /// Its type.
    pub ty: Type,
    /// The bounds of its value, as in a [`FieldSpec`].
    pub options: Vec<SchemaOption>,
}

impl SchemaOption {
    /// Sets a key of a schema to a JSON value.
    pub fn new(name: &str, json: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            json: json.into(),
        }
    }

    /// Sets a key of a schema to a string.
    pub fn text(name: &str, text: &str) -> Self {
        Self::new(name, quote(text))
    }

    /// Sets a key of a schema to a list of strings.
    pub fn list(name: &str, items: &[&str]) -> Self {
        let items: Vec<String> = items.iter().map(|item| quote(item)).collect();
        Self::new(name, format!("[{}]", items.join(",")))
    }
}

/// The rule that takes these tokens, whichever order they are listed in.
#[doc(hidden)]
pub fn listed_tokens(tokens: impl IntoIterator<Item = TokenId>) -> TokenDeposits {
    let tokens: BTreeSet<Id> = tokens.into_iter().map(Id::from).collect();
    TokenDeposits::Listed(tokens.into_iter().collect())
}

/// A string as JSON.
fn quote(text: &str) -> String {
    let mut json = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => {
                json.push('\\');
                json.push(c);
            }
            c if c.is_control() => json.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => json.push(c),
        }
    }
    json.push('"');
    json
}

impl CollectionSpec {
    /// Sets a key of the document type's schema, like `propertyConstraints`, to a JSON value.
    pub fn option(mut self, name: &str, json: impl Into<String>) -> Self {
        self.options.push(SchemaOption::new(name, json));
        self
    }

    /// Adds an index.
    pub fn index(mut self, index: IndexSpec) -> Self {
        self.indexes.push(index);
        self
    }

    /// Sets a key of a property's schema, like `refersTo`, to a JSON value. The build fails if
    /// there is no such property.
    pub fn field_option(mut self, field: &str, name: &str, json: impl Into<String>) -> Self {
        match self.fields.iter_mut().find(|spec| spec.name == field) {
            Some(spec) => spec.options.push(SchemaOption::new(name, json)),
            None => panic!("the document type {} has no property {field}", self.name),
        }
        self
    }

    /// Asks Platform to fill in a property like `$updatedAt` on every document.
    pub fn system_field(mut self, name: &str) -> Self {
        self.system_fields.push(name.into());
        self
    }
}

impl IndexSpec {
    /// An index over some properties, in this order.
    pub fn new(name: &str, fields: &[&str]) -> Self {
        Self {
            name: name.into(),
            fields: fields.iter().map(|field| (*field).into()).collect(),
            options: Vec::new(),
        }
    }

    /// Sets a key of the index's schema, like `timeRange`, to a JSON value.
    pub fn option(mut self, name: &str, json: impl Into<String>) -> Self {
        self.options.push(SchemaOption::new(name, json));
        self
    }
}
