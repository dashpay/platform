//! Whether a definition writes as a schema, found without writing the schema.
//!
//! A definition is written as a schema with `serde`, into JSON
//! ([`DocumentTypeDefinition::to_schema`](super::DocumentTypeDefinition::to_schema)), and a
//! definition does not write for one of two reasons: a value of it refuses to be serialized (a
//! definition nested deeper than one holds), or the JSON written nests deeper than a schema
//! registers. A node building a document type from a definition needs that answer and nothing
//! of the schema.
//!
//! [`written_depth`] gives it: it serializes the value with `serde` into a serializer that
//! keeps nothing, and counts how deep the JSON `serde_json::to_value` would have built nests.
//! The value is serialized by the same code either way, so it refuses what writing the JSON
//! refuses, with the same error, and nothing is allocated for the values passed over.
//!
//! The serializer mirrors how `serde_json` builds a value from each kind `serde` can
//! serialize: a struct, a map and a variant holding a value are objects; a sequence, a tuple
//! and bytes are lists; everything else holds no other value. A list and an object each nest
//! one level, one at the root included, empty or not. A test holds the depth counted here to
//! the depth of the JSON written, for every kind and over generated definitions.
//!
//! One thing it does not mirror: JSON keeps the last value an object is given under a name, and
//! this counts every value it is given. A type that writes one name twice in an object, as two
//! flattened maps sharing a name would, could be counted deeper than its JSON nests. No type
//! of the grammar does: a group of keywords writes each keyword once, and a map of names
//! never holds a name twice (`OrderedMap`, `SortedMap`). It is for those types, not for any
//! value `serde` serializes.

use serde::ser::{
    Impossible, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant,
    SerializeTuple, SerializeTupleStruct, SerializeTupleVariant,
};
use serde::{Serialize, Serializer};
use std::cell::Cell;
use std::fmt;

/// How deep the JSON `value` is written as nests: 0 for a value holding no other, and one
/// more for each list or object inside another, the outermost included. An error where `value`
/// refuses to be serialized, with the message writing it as JSON gives.
///
/// For a value that writes no name twice in one object, as every type of the grammar is: a
/// value written under a name and then written over is counted all the same (see the module
/// documentation).
pub(super) fn written_depth<T: Serialize + ?Sized>(value: &T) -> Result<usize, NotWritten> {
    let deepest = Cell::new(0);
    value.serialize(Depth {
        outside: 0,
        deepest: &deepest,
    })?;
    Ok(deepest.get())
}

/// Why a value is not written: the error of the value that refused to be serialized, or of a
/// form JSON has no place for.
#[derive(Debug)]
pub(super) struct NotWritten(String);

impl fmt::Display for NotWritten {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for NotWritten {}

impl serde::ser::Error for NotWritten {
    fn custom<T: fmt::Display>(message: T) -> Self {
        NotWritten(message.to_string())
    }
}

/// A serializer that keeps nothing of a value, and records how deep it nests as JSON.
#[derive(Clone, Copy)]
struct Depth<'a> {
    /// How many lists and objects the value is inside.
    outside: usize,
    /// The deepest any list or object written so far sits.
    deepest: &'a Cell<usize>,
}

impl<'a> Depth<'a> {
    /// A list or an object written here, `levels` of them inside one another: what is written
    /// in the innermost.
    fn inside(self, levels: usize) -> Depth<'a> {
        let depth = self.outside + levels;
        if depth > self.deepest.get() {
            self.deepest.set(depth);
        }
        Depth {
            outside: depth,
            deepest: self.deepest,
        }
    }
}

impl<'a> Serializer for Depth<'a> {
    type Ok = ();
    type Error = NotWritten;
    type SerializeSeq = Depth<'a>;
    type SerializeTuple = Depth<'a>;
    type SerializeTupleStruct = Depth<'a>;
    type SerializeTupleVariant = Depth<'a>;
    type SerializeMap = Depth<'a>;
    type SerializeStruct = Depth<'a>;
    type SerializeStructVariant = Depth<'a>;

    fn serialize_bool(self, _: bool) -> Result<(), NotWritten> {
        Ok(())
    }

    fn serialize_i8(self, _: i8) -> Result<(), NotWritten> {
        Ok(())
    }

    fn serialize_i16(self, _: i16) -> Result<(), NotWritten> {
        Ok(())
    }

    fn serialize_i32(self, _: i32) -> Result<(), NotWritten> {
        Ok(())
    }

    fn serialize_i64(self, _: i64) -> Result<(), NotWritten> {
        Ok(())
    }

    fn serialize_i128(self, value: i128) -> Result<(), NotWritten> {
        // JSON holds an integer of 64 bits, signed or not
        if u64::try_from(value).is_ok() || i64::try_from(value).is_ok() {
            Ok(())
        } else {
            Err(NotWritten("number out of range".to_string()))
        }
    }

    fn serialize_u8(self, _: u8) -> Result<(), NotWritten> {
        Ok(())
    }

    fn serialize_u16(self, _: u16) -> Result<(), NotWritten> {
        Ok(())
    }

    fn serialize_u32(self, _: u32) -> Result<(), NotWritten> {
        Ok(())
    }

    fn serialize_u64(self, _: u64) -> Result<(), NotWritten> {
        Ok(())
    }

    fn serialize_u128(self, value: u128) -> Result<(), NotWritten> {
        if u64::try_from(value).is_ok() {
            Ok(())
        } else {
            Err(NotWritten("number out of range".to_string()))
        }
    }

    fn serialize_f32(self, _: f32) -> Result<(), NotWritten> {
        Ok(())
    }

    fn serialize_f64(self, _: f64) -> Result<(), NotWritten> {
        Ok(())
    }

    fn serialize_char(self, _: char) -> Result<(), NotWritten> {
        Ok(())
    }

    fn serialize_str(self, _: &str) -> Result<(), NotWritten> {
        Ok(())
    }

    fn serialize_bytes(self, _: &[u8]) -> Result<(), NotWritten> {
        // A list of numbers
        self.inside(1);
        Ok(())
    }

    fn serialize_none(self) -> Result<(), NotWritten> {
        Ok(())
    }

    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<(), NotWritten> {
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<(), NotWritten> {
        Ok(())
    }

    fn serialize_unit_struct(self, _: &'static str) -> Result<(), NotWritten> {
        Ok(())
    }

    fn serialize_unit_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
    ) -> Result<(), NotWritten> {
        Ok(())
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        value: &T,
    ) -> Result<(), NotWritten> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        value: &T,
    ) -> Result<(), NotWritten> {
        // An object of the variant's name, holding the value
        value.serialize(self.inside(1))
    }

    fn serialize_seq(self, _: Option<usize>) -> Result<Depth<'a>, NotWritten> {
        Ok(self.inside(1))
    }

    fn serialize_tuple(self, _: usize) -> Result<Depth<'a>, NotWritten> {
        Ok(self.inside(1))
    }

    fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<Depth<'a>, NotWritten> {
        Ok(self.inside(1))
    }

    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Depth<'a>, NotWritten> {
        // An object of the variant's name, holding a list
        Ok(self.inside(2))
    }

    fn serialize_map(self, _: Option<usize>) -> Result<Depth<'a>, NotWritten> {
        Ok(self.inside(1))
    }

    fn serialize_struct(self, _: &'static str, _: usize) -> Result<Depth<'a>, NotWritten> {
        Ok(self.inside(1))
    }

    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Depth<'a>, NotWritten> {
        // An object of the variant's name, holding an object
        Ok(self.inside(2))
    }
}

impl SerializeSeq for Depth<'_> {
    type Ok = ();
    type Error = NotWritten;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), NotWritten> {
        value.serialize(*self)
    }

    fn end(self) -> Result<(), NotWritten> {
        Ok(())
    }
}

impl SerializeTuple for Depth<'_> {
    type Ok = ();
    type Error = NotWritten;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), NotWritten> {
        value.serialize(*self)
    }

    fn end(self) -> Result<(), NotWritten> {
        Ok(())
    }
}

impl SerializeTupleStruct for Depth<'_> {
    type Ok = ();
    type Error = NotWritten;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), NotWritten> {
        value.serialize(*self)
    }

    fn end(self) -> Result<(), NotWritten> {
        Ok(())
    }
}

impl SerializeTupleVariant for Depth<'_> {
    type Ok = ();
    type Error = NotWritten;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), NotWritten> {
        value.serialize(*self)
    }

    fn end(self) -> Result<(), NotWritten> {
        Ok(())
    }
}

impl SerializeMap for Depth<'_> {
    type Ok = ();
    type Error = NotWritten;

    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), NotWritten> {
        key.serialize(Key)
    }

    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), NotWritten> {
        value.serialize(*self)
    }

    fn end(self) -> Result<(), NotWritten> {
        Ok(())
    }
}

impl SerializeStruct for Depth<'_> {
    type Ok = ();
    type Error = NotWritten;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        _: &'static str,
        value: &T,
    ) -> Result<(), NotWritten> {
        value.serialize(*self)
    }

    fn end(self) -> Result<(), NotWritten> {
        Ok(())
    }
}

impl SerializeStructVariant for Depth<'_> {
    type Ok = ();
    type Error = NotWritten;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        _: &'static str,
        value: &T,
    ) -> Result<(), NotWritten> {
        value.serialize(*self)
    }

    fn end(self) -> Result<(), NotWritten> {
        Ok(())
    }
}

/// The serializer of the name of an entry of an object: JSON names an entry with a text, and
/// `serde_json` writes a character, a boolean, a number and the name of a variant as one. It
/// refuses every other key.
struct Key;

/// What `serde_json` refuses a key with that is no text and is not written as one.
fn key_must_be_a_string<T>() -> Result<T, NotWritten> {
    Err(NotWritten("key must be a string".to_string()))
}

/// What `serde_json` refuses a key with that is a number JSON has none for.
fn float_key_must_be_finite() -> NotWritten {
    NotWritten("float key must be finite (got NaN or +/-inf)".to_string())
}

impl Serializer for Key {
    type Ok = ();
    type Error = NotWritten;
    type SerializeSeq = Impossible<(), NotWritten>;
    type SerializeTuple = Impossible<(), NotWritten>;
    type SerializeTupleStruct = Impossible<(), NotWritten>;
    type SerializeTupleVariant = Impossible<(), NotWritten>;
    type SerializeMap = Impossible<(), NotWritten>;
    type SerializeStruct = Impossible<(), NotWritten>;
    type SerializeStructVariant = Impossible<(), NotWritten>;

    fn serialize_bool(self, _: bool) -> Result<(), NotWritten> {
        Ok(())
    }

    fn serialize_i8(self, _: i8) -> Result<(), NotWritten> {
        Ok(())
    }

    fn serialize_i16(self, _: i16) -> Result<(), NotWritten> {
        Ok(())
    }

    fn serialize_i32(self, _: i32) -> Result<(), NotWritten> {
        Ok(())
    }

    fn serialize_i64(self, _: i64) -> Result<(), NotWritten> {
        Ok(())
    }

    fn serialize_i128(self, _: i128) -> Result<(), NotWritten> {
        Ok(())
    }

    fn serialize_u8(self, _: u8) -> Result<(), NotWritten> {
        Ok(())
    }

    fn serialize_u16(self, _: u16) -> Result<(), NotWritten> {
        Ok(())
    }

    fn serialize_u32(self, _: u32) -> Result<(), NotWritten> {
        Ok(())
    }

    fn serialize_u64(self, _: u64) -> Result<(), NotWritten> {
        Ok(())
    }

    fn serialize_u128(self, _: u128) -> Result<(), NotWritten> {
        Ok(())
    }

    fn serialize_f32(self, value: f32) -> Result<(), NotWritten> {
        if value.is_finite() {
            Ok(())
        } else {
            Err(float_key_must_be_finite())
        }
    }

    fn serialize_f64(self, value: f64) -> Result<(), NotWritten> {
        if value.is_finite() {
            Ok(())
        } else {
            Err(float_key_must_be_finite())
        }
    }

    fn serialize_char(self, _: char) -> Result<(), NotWritten> {
        Ok(())
    }

    fn serialize_str(self, _: &str) -> Result<(), NotWritten> {
        Ok(())
    }

    fn serialize_bytes(self, _: &[u8]) -> Result<(), NotWritten> {
        key_must_be_a_string()
    }

    fn serialize_none(self) -> Result<(), NotWritten> {
        key_must_be_a_string()
    }

    fn serialize_some<T: Serialize + ?Sized>(self, _: &T) -> Result<(), NotWritten> {
        key_must_be_a_string()
    }

    fn serialize_unit(self) -> Result<(), NotWritten> {
        key_must_be_a_string()
    }

    fn serialize_unit_struct(self, _: &'static str) -> Result<(), NotWritten> {
        key_must_be_a_string()
    }

    fn serialize_unit_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
    ) -> Result<(), NotWritten> {
        Ok(())
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        value: &T,
    ) -> Result<(), NotWritten> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: &T,
    ) -> Result<(), NotWritten> {
        key_must_be_a_string()
    }

    fn serialize_seq(self, _: Option<usize>) -> Result<Self::SerializeSeq, NotWritten> {
        key_must_be_a_string()
    }

    fn serialize_tuple(self, _: usize) -> Result<Self::SerializeTuple, NotWritten> {
        key_must_be_a_string()
    }

    fn serialize_tuple_struct(
        self,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeTupleStruct, NotWritten> {
        key_must_be_a_string()
    }

    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeTupleVariant, NotWritten> {
        key_must_be_a_string()
    }

    fn serialize_map(self, _: Option<usize>) -> Result<Self::SerializeMap, NotWritten> {
        key_must_be_a_string()
    }

    fn serialize_struct(
        self,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeStruct, NotWritten> {
        key_must_be_a_string()
    }

    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeStructVariant, NotWritten> {
        key_must_be_a_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeMap;

    /// How deep `json` nests, as `deeper_than_a_schema_registers` counts it.
    fn depth_of(json: &serde_json::Value) -> usize {
        match json {
            serde_json::Value::Array(values) => {
                1 + values.iter().map(depth_of).max().unwrap_or_default()
            }
            serde_json::Value::Object(entries) => {
                1 + entries.values().map(depth_of).max().unwrap_or_default()
            }
            _ => 0,
        }
    }

    /// The depth counted is the depth of the JSON written, and a value that refuses to be
    /// written refuses with the same message.
    fn assert_as_written<T: Serialize + fmt::Debug>(value: &T) {
        match serde_json::to_value(value) {
            Ok(json) => assert_eq!(
                written_depth(value).unwrap_or_else(|error| panic!("{value:?}: {error}")),
                depth_of(&json),
                "{value:?} is written as {json}"
            ),
            Err(error) => assert_eq!(
                written_depth(value)
                    .expect_err("expected a value JSON refuses to be refused")
                    .to_string(),
                error.to_string(),
                "{value:?}"
            ),
        }
    }

    #[derive(Debug, Serialize)]
    struct Unit;

    #[derive(Debug, Serialize)]
    struct Newtype(Vec<u8>);

    #[derive(Debug, Serialize)]
    struct Pair(u8, Vec<u8>);

    #[derive(Debug, Serialize)]
    struct Fields {
        name: String,
        inner: Option<Box<Fields>>,
        #[serde(flatten)]
        more: BTreeMap<String, Vec<u8>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        left_out: Option<u8>,
    }

    #[derive(Debug, Serialize)]
    enum Variants {
        Unit,
        Newtype(Vec<u8>),
        Tuple(u8, Vec<Vec<u8>>),
        Struct { values: Vec<u8> },
    }

    #[derive(Debug, Serialize)]
    #[serde(untagged)]
    enum Untagged {
        Number(u64),
        List(Vec<Untagged>),
    }

    #[derive(Debug, Serialize)]
    #[serde(tag = "kind")]
    enum Tagged {
        Leaf { value: u8 },
        Branch { children: Vec<Tagged> },
    }

    #[derive(Debug)]
    struct Bytes(Vec<u8>);

    impl Serialize for Bytes {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_bytes(&self.0)
        }
    }

    #[derive(Debug)]
    struct Refuses;

    impl Serialize for Refuses {
        fn serialize<S: Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
            Err(serde::ser::Error::custom("refused"))
        }
    }

    #[test]
    fn should_count_the_depth_of_the_json_each_kind_of_value_is_written_as() {
        assert_as_written(&true);
        assert_as_written(&7u8);
        assert_as_written(&-7i64);
        assert_as_written(&u64::MAX);
        assert_as_written(&1.5f64);
        assert_as_written(&f64::NAN);
        assert_as_written(&'c');
        assert_as_written(&"text");
        assert_as_written(&());
        assert_as_written(&Unit);
        assert_as_written(&None::<Vec<u8>>);
        assert_as_written(&Some(vec![1u8]));
        assert_as_written(&Vec::<u8>::new());
        assert_as_written(&vec![vec![vec![1u8]], vec![]]);
        assert_as_written(&(1u8, vec![2u8]));
        assert_as_written(&Newtype(vec![1]));
        assert_as_written(&Pair(1, vec![2]));
        assert_as_written(&Bytes(vec![]));
        assert_as_written(&Bytes(vec![1, 2]));
        assert_as_written(&BTreeMap::<String, u8>::new());
        assert_as_written(&BTreeMap::from([("a", vec![vec![1u8]]), ("b", vec![])]));
        assert_as_written(&Fields {
            name: "outer".to_string(),
            inner: Some(Box::new(Fields {
                name: "inner".to_string(),
                inner: None,
                more: BTreeMap::from([("deep".to_string(), vec![1])]),
                left_out: None,
            })),
            more: BTreeMap::new(),
            left_out: Some(1),
        });
        assert_as_written(&Variants::Unit);
        assert_as_written(&Variants::Newtype(vec![1]));
        assert_as_written(&Variants::Tuple(1, vec![vec![2]]));
        assert_as_written(&Variants::Struct { values: vec![1] });
        assert_as_written(&Untagged::List(vec![
            Untagged::Number(1),
            Untagged::List(vec![Untagged::List(vec![])]),
        ]));
        assert_as_written(&Tagged::Branch {
            children: vec![
                Tagged::Leaf { value: 1 },
                Tagged::Branch { children: vec![] },
            ],
        });
        assert_as_written(&json!({ "a": [1, { "b": [[], {}] }], "c": null }));
    }

    /// What the depth is not held to: an object given one name twice keeps the last value in
    /// JSON, and both are counted here. No type of the grammar writes a name twice.
    #[test]
    fn should_count_a_value_written_over_under_the_same_name() {
        #[derive(Debug, Serialize)]
        struct NamedTwice {
            #[serde(flatten)]
            first: BTreeMap<String, Vec<Vec<u8>>>,
            #[serde(flatten)]
            second: BTreeMap<String, u8>,
        }
        let value = NamedTwice {
            first: BTreeMap::from([("name".to_string(), vec![vec![1]])]),
            second: BTreeMap::from([("name".to_string(), 1)]),
        };
        let json = serde_json::to_value(&value).expect("expected the value to write");
        assert_eq!(json, json!({ "name": 1 }));
        assert_eq!(depth_of(&json), 1);
        assert_eq!(written_depth(&value).expect("expected a depth"), 3);
    }

    #[test]
    fn should_write_the_keys_json_writes_and_refuse_the_others_as_it_does() {
        // Written as texts
        assert_as_written(&BTreeMap::from([(1u8, vec![1u8])]));
        assert_as_written(&BTreeMap::from([(-1i64, 1u8)]));
        assert_as_written(&BTreeMap::from([(true, 1u8)]));
        assert_as_written(&BTreeMap::from([('k', 1u8)]));
        // Refused
        assert_as_written(&BTreeMap::from([(Some("k"), 1u8)]));
        assert_as_written(&BTreeMap::from([(vec![1u8], 1u8)]));
        assert_as_written(&BTreeMap::from([((1u8, 2u8), 1u8)]));
        assert_as_written(&BTreeMap::from([((), 1u8)]));
        assert_as_written(&BTreeMap::from([(None::<u8>, 1u8)]));
        assert_as_written(&BTreeMap::from([(BTreeMap::from([(1u8, 1u8)]), 1u8)]));
    }

    #[test]
    fn should_refuse_a_value_that_refuses_to_be_written_with_its_error() {
        assert_as_written(&Refuses);
        assert_as_written(&vec![Some(Refuses)]);
        assert_as_written(&BTreeMap::from([("a", Refuses)]));
        assert_as_written(&i128::MAX);
        assert_as_written(&i128::MIN);
        assert_as_written(&u128::MAX);
        assert_as_written(&(u64::MAX as u128));
        assert_as_written(&(i64::MIN as i128));
    }
}
