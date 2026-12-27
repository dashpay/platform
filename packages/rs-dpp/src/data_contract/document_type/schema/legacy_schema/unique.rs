//! Whether a list holds no value twice, as the JSON Schema validator of protocol versions 1
//! to 14 decided it for `uniqueItems`.

use crate::data_contract::document_type::schema::validation_schema::equal_json;
use serde_json::Value as JsonValue;
use std::collections::hash_map::DefaultHasher;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};

/// How many items the meta-schema check compared pairwise for `uniqueItems`; it compared a
/// longer list by each item's JSON value and form.
const UNIQUE_ITEMS_PAIRWISE_LIMIT: usize = 15;

/// Whether no two of `items` are alike as the meta-schema check compared them for
/// `uniqueItems`: up to [`UNIQUE_ITEMS_PAIRWISE_LIMIT`] items as [`equal_json`] compares,
/// numbers by value across their readings; more by their JSON value and form, where numbers
/// of one reading compare by value, `1` and `1.0` differ, `0.0` and `-0.0` differ, wherever
/// they sit in an item, and objects with the same entries are equal whatever their order.
pub(crate) fn unique_as_the_meta_schema_check_compared(items: &[JsonValue]) -> bool {
    if items.len() <= UNIQUE_ITEMS_PAIRWISE_LIMIT {
        return items.iter().enumerate().all(|(index, item)| {
            items
                .iter()
                .skip(index + 1)
                .all(|other| !equal_json(item, other))
        });
    }
    // The first repeat ends the check; the value and form, not the hash, decides what repeats
    let mut seen = HashSet::with_capacity(items.len());
    items.iter().all(|item| seen.insert(JsonForm(item)))
}

/// An item of a list [`unique_as_the_meta_schema_check_compared`] holds past
/// [`UNIQUE_ITEMS_PAIRWISE_LIMIT`]: equal to another as [`same_json_form`] says, hashed as
/// [`hash_json_form`] hashes it.
struct JsonForm<'a>(&'a JsonValue);

impl PartialEq for JsonForm<'_> {
    fn eq(&self, other: &Self) -> bool {
        same_json_form(self.0, other.0)
    }
}

impl Eq for JsonForm<'_> {}

impl Hash for JsonForm<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        hash_json_form(self.0, state);
    }
}

/// Hashes `value` so that two values [`same_json_form`] holds alike hash alike: numbers by
/// their reading and value, floats bit for bit, an object's entries in any order.
fn hash_json_form<H: Hasher>(value: &JsonValue, state: &mut H) {
    match value {
        JsonValue::Null => state.write_u8(0),
        JsonValue::Bool(value) => {
            state.write_u8(1);
            value.hash(state);
        }
        JsonValue::Number(number) => {
            state.write_u8(2);
            if number.is_f64() {
                state.write_u8(2);
                number.as_f64().map(f64::to_bits).hash(state);
            } else if let Some(number) = number.as_u64() {
                state.write_u8(0);
                number.hash(state);
            } else {
                state.write_u8(1);
                number.as_i64().hash(state);
            }
        }
        JsonValue::String(value) => {
            state.write_u8(3);
            value.hash(state);
        }
        JsonValue::Array(items) => {
            state.write_u8(4);
            items.len().hash(state);
            for item in items {
                hash_json_form(item, state);
            }
        }
        JsonValue::Object(map) => {
            state.write_u8(5);
            map.len().hash(state);
            // Entries in any order: a sum of their own hashes
            let entries = map.iter().fold(0_u64, |sum, (key, value)| {
                let mut entry = DefaultHasher::new();
                key.hash(&mut entry);
                hash_json_form(value, &mut entry);
                sum.wrapping_add(entry.finish())
            });
            entries.hash(state);
        }
    }
}

/// Whether two values are the same JSON value in the same form: numbers of one reading
/// (unsigned, signed or float), floats bit for bit.
pub(crate) fn same_json_form(left: &JsonValue, right: &JsonValue) -> bool {
    match (left, right) {
        (JsonValue::Null, JsonValue::Null) => true,
        (JsonValue::Bool(left), JsonValue::Bool(right)) => left == right,
        (JsonValue::String(left), JsonValue::String(right)) => left == right,
        (JsonValue::Number(left), JsonValue::Number(right)) => {
            if left.is_f64() || right.is_f64() {
                left.is_f64()
                    && right.is_f64()
                    && left.as_f64().map(f64::to_bits) == right.as_f64().map(f64::to_bits)
            } else if left.is_u64() || right.is_u64() {
                left.as_u64().is_some() && left.as_u64() == right.as_u64()
            } else {
                left.as_i64() == right.as_i64()
            }
        }
        (JsonValue::Array(left), JsonValue::Array(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right)
                    .all(|(left, right)| same_json_form(left, right))
        }
        (JsonValue::Object(left), JsonValue::Object(right)) => {
            left.len() == right.len()
                && left.iter().all(|(key, left)| {
                    right
                        .get(key)
                        .is_some_and(|right| same_json_form(left, right))
                })
        }
        _ => false,
    }
}
