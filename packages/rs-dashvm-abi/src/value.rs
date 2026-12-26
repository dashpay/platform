//! Property values and documents as a guest reads and writes them.

use crate::Id;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use bincode::de::{BorrowUntrustedDecoder, UntrustedDecoder};
use bincode::enc::Encoder;
use bincode::error::{DecodeError, EncodeError};
use bincode::{BorrowDecodeUntrusted, DecodeUntrusted, Encode};
use core::ops::{Deref, DerefMut};

/// How deeply arrays and maps may nest. Decoding refuses a deeper value before it recurses, so
/// bytes a guest hands over cannot exhaust the node's stack.
pub const MAX_VALUE_DEPTH: usize = 32;

/// The most elements an array or a map may hold.
pub const MAX_VALUE_ELEMENTS: usize = 65_536;

/// One value of a document property or an argument.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// No value.
    Null,
    /// A boolean.
    Bool(bool),
    /// An unsigned integer of up to 64 bits.
    U64(u64),
    /// A signed integer of up to 64 bits.
    I64(i64),
    /// A 128-bit unsigned integer.
    U128(u128),
    /// A 128-bit signed integer.
    I128(i128),
    /// A 64-bit float.
    F64(f64),
    /// A string.
    Text(String),
    /// A byte array.
    Bytes(Vec<u8>),
    /// An identifier.
    Identifier(Id),
    /// A list.
    Array(Vec<Value>),
    /// An object, its keys in order.
    Map(Properties),
}

impl Value {
    fn encode_at<E: Encoder>(&self, encoder: &mut E, depth: usize) -> Result<(), EncodeError> {
        if depth > MAX_VALUE_DEPTH {
            return Err(EncodeError::Other("the value nests too deeply"));
        }
        match self {
            Value::Null => 0u8.encode(encoder),
            Value::Bool(value) => (1u8, value).encode(encoder),
            Value::U64(value) => (2u8, value).encode(encoder),
            Value::I64(value) => (3u8, value).encode(encoder),
            Value::U128(value) => (4u8, value).encode(encoder),
            Value::I128(value) => (5u8, value).encode(encoder),
            Value::F64(value) => (6u8, value).encode(encoder),
            Value::Text(value) => (7u8, value).encode(encoder),
            Value::Bytes(value) => (8u8, value).encode(encoder),
            Value::Identifier(value) => (9u8, value).encode(encoder),
            Value::Array(values) => {
                (10u8, values.len() as u64).encode(encoder)?;
                values
                    .iter()
                    .try_for_each(|value| value.encode_at(encoder, depth + 1))
            }
            Value::Map(properties) => {
                11u8.encode(encoder)?;
                properties.encode_at(encoder, depth + 1)
            }
        }
    }

    fn decode_at<C, D: UntrustedDecoder<Context = C>>(
        decoder: &mut D,
        depth: usize,
    ) -> Result<Self, DecodeError> {
        if depth > MAX_VALUE_DEPTH {
            return Err(DecodeError::Other("the value nests too deeply"));
        }
        Ok(match u8::decode_untrusted(decoder)? {
            0 => Value::Null,
            1 => Value::Bool(DecodeUntrusted::decode_untrusted(decoder)?),
            2 => Value::U64(DecodeUntrusted::decode_untrusted(decoder)?),
            3 => Value::I64(DecodeUntrusted::decode_untrusted(decoder)?),
            4 => Value::U128(DecodeUntrusted::decode_untrusted(decoder)?),
            5 => Value::I128(DecodeUntrusted::decode_untrusted(decoder)?),
            6 => Value::F64(DecodeUntrusted::decode_untrusted(decoder)?),
            7 => Value::Text(DecodeUntrusted::decode_untrusted(decoder)?),
            8 => Value::Bytes(DecodeUntrusted::decode_untrusted(decoder)?),
            9 => Value::Identifier(DecodeUntrusted::decode_untrusted(decoder)?),
            10 => {
                let length = decode_length(decoder)?;
                let mut values = Vec::new();
                for _ in 0..length {
                    values.push(Value::decode_at(decoder, depth + 1)?);
                }
                Value::Array(values)
            }
            11 => Value::Map(Properties::decode_at(decoder, depth + 1)?),
            _ => return Err(DecodeError::Other("unknown value kind")),
        })
    }
}

fn decode_length<C, D: UntrustedDecoder<Context = C>>(
    decoder: &mut D,
) -> Result<usize, DecodeError> {
    let length = u64::decode_untrusted(decoder)?;
    usize::try_from(length)
        .ok()
        .filter(|length| *length <= MAX_VALUE_ELEMENTS)
        .ok_or(DecodeError::Other("the value holds too many elements"))
}

/// The properties of a document or the fields of an object, by name.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Properties(pub BTreeMap<String, Value>);

impl Properties {
    fn encode_at<E: Encoder>(&self, encoder: &mut E, depth: usize) -> Result<(), EncodeError> {
        (self.0.len() as u64).encode(encoder)?;
        self.0.iter().try_for_each(|(key, value)| {
            key.encode(encoder)?;
            value.encode_at(encoder, depth)
        })
    }

    fn decode_at<C, D: UntrustedDecoder<Context = C>>(
        decoder: &mut D,
        depth: usize,
    ) -> Result<Self, DecodeError> {
        let length = decode_length(decoder)?;
        let mut entries = BTreeMap::new();
        for _ in 0..length {
            let key = String::decode_untrusted(decoder)?;
            if entries
                .last_key_value()
                .is_some_and(|(last, _)| *last >= key)
            {
                return Err(DecodeError::Other("the keys of a map are out of order"));
            }
            entries.insert(key, Value::decode_at(decoder, depth)?);
        }
        Ok(Self(entries))
    }
}

impl Deref for Properties {
    type Target = BTreeMap<String, Value>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for Properties {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl FromIterator<(String, Value)> for Properties {
    fn from_iter<I: IntoIterator<Item = (String, Value)>>(iter: I) -> Self {
        Self(iter.into_iter().collect())
    }
}

macro_rules! bounded_codec {
    ($($type:ty),*) => {$(
        impl Encode for $type {
            fn encode<E: Encoder>(&self, encoder: &mut E) -> Result<(), EncodeError> {
                self.encode_at(encoder, 0)
            }
        }

        impl<C> DecodeUntrusted<C> for $type {
            fn decode_untrusted<D: UntrustedDecoder<Context = C>>(
                decoder: &mut D,
            ) -> Result<Self, DecodeError> {
                Self::decode_at(decoder, 0)
            }
        }

        impl<'de, C> BorrowDecodeUntrusted<'de, C> for $type {
            fn borrow_decode_untrusted<D: BorrowUntrustedDecoder<'de, Context = C>>(
                decoder: &mut D,
            ) -> Result<Self, DecodeError> {
                Self::decode_at(decoder, 0)
            }
        }
    )*};
}

bounded_codec!(Value, Properties);

/// A stored document as a guest reads it. The host sets everything beside `properties`.
#[derive(Clone, Debug, PartialEq, Encode, DecodeUntrusted)]
pub struct Document {
    /// The document's id.
    pub id: Id,
    /// The identity or contract that owns it.
    pub owner_id: Id,
    /// How many times it was written, for a type whose documents can change.
    pub revision: Option<u64>,
    /// The block time it was created at, in milliseconds, when its type records it.
    pub created_at: Option<u64>,
    /// The block time it was last changed at, in milliseconds, when its type records it.
    pub updated_at: Option<u64>,
    /// Its properties.
    pub properties: Properties,
}
