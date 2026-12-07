//! The size of a document's values as generation 3 measures them against the per-value cap.
//!
//! [`Value::has_data_larger_than`], which generations 1 and 2 measure with, takes a
//! `Value::Bytes` as one value of as many bytes as it holds, and a list one element at a time.
//! A byte array arrives in either form: the document serializer reads a list of `Value::U8` as
//! the same bytes ([`Value::to_binary_bytes`]), and stores it as one binary field. Generation 3
//! measures a byte array the document type declares as one value in either form, so the same
//! bytes get the same answer. Every other value, ordinary and typed lists included, is measured
//! as `has_data_larger_than` measures it, in the same order.

use crate::data_contract::document_type::array::ArrayItemType;
use crate::data_contract::document_type::{DocumentProperty, DocumentPropertyType};
use indexmap::IndexMap;
use platform_value::Value;

/// What the document type declares a value to be, as far as measuring it goes.
#[derive(Clone, Copy)]
pub(super) enum Declared<'d> {
    /// Nothing that changes how it is measured: an undeclared value, or a declared one that
    /// is no byte array and holds none.
    Other,
    /// An object of these properties.
    Object(&'d IndexMap<String, DocumentProperty>),
    /// A byte array.
    ByteArray,
    /// A typed list of elements of this type.
    ElementsOf(&'d DocumentPropertyType),
    /// A list of byte arrays.
    ByteArrays,
}

impl<'d> Declared<'d> {
    fn of(property_type: &'d DocumentPropertyType) -> Self {
        match property_type {
            DocumentPropertyType::ByteArray(_) => Declared::ByteArray,
            DocumentPropertyType::Object(properties) => Declared::Object(properties),
            DocumentPropertyType::TypedArray(typed_array) => {
                Declared::ElementsOf(&typed_array.item_type)
            }
            DocumentPropertyType::Array(ArrayItemType::ByteArray(..)) => Declared::ByteArrays,
            _ => Declared::Other,
        }
    }

    /// What the member `name` of this value is declared to be.
    fn member(self, name: &str) -> Self {
        match self {
            Declared::Object(properties) => {
                properties.get(name).map_or(Declared::Other, |property| {
                    Declared::of(&property.property_type)
                })
            }
            _ => Declared::Other,
        }
    }

    /// What an element of this value is declared to be, when it is a list.
    fn element(self) -> Self {
        match self {
            Declared::ElementsOf(item_type) => Declared::of(item_type),
            Declared::ByteArrays => Declared::ByteArray,
            _ => Declared::Other,
        }
    }

    /// What the value at the dotted `path` below this one is declared to be.
    pub(super) fn at_path(self, path: &str) -> Self {
        path.split('.')
            .fold(self, |declared, name| declared.member(name))
    }
}

/// The first value in `value` holding more than `size` bytes, with the outermost map key or
/// list element of `value` it is found under, as [`Value::has_data_larger_than`] gives them,
/// except that a byte array `declared` declares, held as a list of `Value::U8`, is one value of
/// as many bytes as the list has members, as it is when held as `Value::Bytes`. A list
/// declared as a byte array that holds any other member is not read as bytes, and is measured
/// element by element as before.
///
/// Containers are walked with a stack, as `has_data_larger_than` walks them, so stack use does
/// not grow with the nesting of the value.
pub(super) fn first_value_larger_than<'a>(
    value: &'a Value,
    declared: Declared<'_>,
    size: u32,
) -> Option<(Option<&'a Value>, u32)> {
    let mut pending = vec![(value, None, declared)];

    while let Some((value, reported_value, declared)) = pending.pop() {
        let actual_size = match value {
            Value::Array(members)
                if matches!(declared, Declared::ByteArray)
                    && members.iter().all(|member| matches!(member, Value::U8(_))) =>
            {
                (members.len() > size as usize)
                    .then(|| u32::try_from(members.len()).unwrap_or(u32::MAX))
            }
            Value::Array(values) => {
                let element = declared.element();
                for value in values.iter().rev() {
                    pending.push((value, reported_value.or(Some(value)), element));
                }
                continue;
            }
            Value::Map(map) => {
                for (key, value) in map.iter().rev() {
                    let member = match key {
                        Value::Text(name) => declared.member(name),
                        _ => Declared::Other,
                    };
                    pending.push((value, reported_value.or(Some(key)), member));
                }
                continue;
            }
            // A value holding no other is measured exactly as `has_data_larger_than`
            // measures it
            scalar => scalar
                .has_data_larger_than(size)
                .map(|(_, actual_size)| actual_size),
        };

        if let Some(actual_size) = actual_size {
            return Some((reported_value, actual_size));
        }
    }

    None
}
