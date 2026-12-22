//! The types a contract stores, takes as arguments and returns.

use crate::declare::Type;
use crate::error::{Error, Result};
use crate::identifier::Identifier;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem;
pub use dashvm_abi::value::{Properties, Value};

/// A type that can be a property of a document, an argument or a result.
///
/// Derive it for a struct with named fields, which becomes an object, or for an enum without
/// data, which becomes the name of its variant:
///
/// ```
/// use dash_sdk_contract::prelude::*;
///
/// #[derive(ContractType)]
/// pub struct Move {
///     pub player: IdentityId,
///     pub kind: Kind,
/// }
///
/// #[derive(ContractType)]
/// pub enum Kind {
///     Left,
///     Right,
/// }
/// # fn main() {}
/// ```
pub trait ContractType: Sized {
    /// What the type is, for the document schemas and the generated clients.
    fn describe() -> Type;

    /// The value that stands for this one.
    fn into_value(self) -> Value;

    /// Reads a value back. [`Error::UNEXPECTED_VALUE`] if it is of another type or out of range.
    fn from_value(value: Value) -> Result<Self>;
}

macro_rules! integers {
    ($($type:ty: $signed:literal $bits:literal $variant:ident $wide:ty),* $(,)?) => {$(
        impl ContractType for $type {
            fn describe() -> Type {
                Type::Integer { signed: $signed, bits: $bits }
            }

            fn into_value(self) -> Value {
                Value::$variant(<$wide>::from(self))
            }

            fn from_value(value: Value) -> Result<Self> {
                let integer = match value {
                    Value::U64(value) => value.try_into().ok(),
                    Value::I64(value) => value.try_into().ok(),
                    Value::U128(value) => value.try_into().ok(),
                    Value::I128(value) => value.try_into().ok(),
                    _ => None,
                };
                integer.ok_or(Error::UNEXPECTED_VALUE)
            }
        }
    )*};
}

integers! {
    u8: false 8 U64 u64,
    u16: false 16 U64 u64,
    u32: false 32 U64 u64,
    u64: false 64 U64 u64,
    u128: false 128 U128 u128,
    i8: true 8 I64 i64,
    i16: true 16 I64 i64,
    i32: true 32 I64 i64,
    i64: true 64 I64 i64,
    i128: true 128 I128 i128,
}

macro_rules! simple {
    ($($type:ty: $description:expr, $variant:ident),* $(,)?) => {$(
        impl ContractType for $type {
            fn describe() -> Type {
                $description
            }

            fn into_value(self) -> Value {
                Value::$variant(self)
            }

            fn from_value(value: Value) -> Result<Self> {
                match value {
                    Value::$variant(value) => Ok(value),
                    _ => Err(Error::UNEXPECTED_VALUE),
                }
            }
        }
    )*};
}

simple! {
    bool: Type::Bool, Bool,
    f64: Type::Float, F64,
    String: Type::Text, Text,
}

/// Nothing, which a method without a result returns.
impl ContractType for () {
    fn describe() -> Type {
        Type::Nothing
    }

    fn into_value(self) -> Value {
        Value::Null
    }

    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::Null => Ok(()),
            _ => Err(Error::UNEXPECTED_VALUE),
        }
    }
}

impl ContractType for Identifier {
    fn describe() -> Type {
        Type::Identifier
    }

    fn into_value(self) -> Value {
        Value::Identifier(self.0)
    }

    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::Identifier(id) => Ok(Self(id)),
            Value::Bytes(bytes) => bytes
                .try_into()
                .map(Self)
                .map_err(|_| Error::UNEXPECTED_VALUE),
            _ => Err(Error::UNEXPECTED_VALUE),
        }
    }
}

/// A byte array of any length. `Vec<u8>` is a list of numbers.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Bytes(pub Vec<u8>);

impl ContractType for Bytes {
    fn describe() -> Type {
        Type::Bytes { length: None }
    }

    fn into_value(self) -> Value {
        Value::Bytes(self.0)
    }

    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::Bytes(bytes) => Ok(Self(bytes)),
            Value::Identifier(id) => Ok(Self(id.to_vec())),
            _ => Err(Error::UNEXPECTED_VALUE),
        }
    }
}

impl<const LENGTH: usize> ContractType for [u8; LENGTH] {
    fn describe() -> Type {
        Type::Bytes {
            length: Some(LENGTH as u32),
        }
    }

    fn into_value(self) -> Value {
        Value::Bytes(self.to_vec())
    }

    fn from_value(value: Value) -> Result<Self> {
        let Bytes(bytes) = Bytes::from_value(value)?;
        bytes.try_into().map_err(|_| Error::UNEXPECTED_VALUE)
    }
}

impl<T: ContractType> ContractType for Vec<T> {
    fn describe() -> Type {
        Type::List(Box::new(T::describe()))
    }

    fn into_value(self) -> Value {
        Value::Array(self.into_iter().map(T::into_value).collect())
    }

    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::Array(values) => values.into_iter().map(T::from_value).collect(),
            _ => Err(Error::UNEXPECTED_VALUE),
        }
    }
}

/// A value that may be missing.
impl<T: ContractType> ContractType for Option<T> {
    fn describe() -> Type {
        Type::Optional(Box::new(T::describe()))
    }

    fn into_value(self) -> Value {
        self.map_or(Value::Null, T::into_value)
    }

    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::Null => Ok(None),
            value => T::from_value(value).map(Some),
        }
    }
}

/// Any value at all.
impl ContractType for Value {
    fn describe() -> Type {
        Type::Any
    }

    fn into_value(self) -> Value {
        self
    }

    fn from_value(value: Value) -> Result<Self> {
        Ok(value)
    }
}

/// Sets a property. One without a value is left out.
#[doc(hidden)]
pub fn put(properties: &mut Properties, name: &str, value: impl ContractType) {
    let value = value.into_value();
    if value != Value::Null {
        properties.insert(name.into(), value);
    }
}

/// Takes a property out. A missing one has no value.
#[doc(hidden)]
pub fn take<T: ContractType>(properties: &mut Properties, name: &str) -> Result<T> {
    // Taking the entry out of the map instead would link the code that balances its tree.
    let value = properties
        .get_mut(name)
        .map(|value| mem::replace(value, Value::Null));
    T::from_value(value.unwrap_or(Value::Null))
}

/// The properties of an object.
#[doc(hidden)]
pub fn object(value: Value) -> Result<Properties> {
    match value {
        Value::Map(properties) => Ok(properties),
        _ => Err(Error::UNEXPECTED_VALUE),
    }
}
