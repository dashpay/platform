//! The small shapes the definition's keywords share: maps that keep the order they were written
//! in, a value that is one thing or a list of them, and the literals a keyword takes.

use bincode::de::{BorrowDecoder, BorrowUntrustedDecoder, Decoder, UntrustedDecoder};
use bincode::error::DecodeError;
use bincode::{BorrowDecode, BorrowDecodeUntrusted, Decode, DecodeUntrusted, Encode};
use serde::de::{Error as _, MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeSet;
use std::fmt;
use std::marker::PhantomData;

/// A map in the order it was written. A document schema is read in that order in places (an
/// object stores its members in the order its `properties` lists them), so the definition keeps
/// it wherever a schema holds a map of names. A name written twice is refused, read from JSON or
/// decoded from bytes.
#[derive(Debug, Clone, PartialEq, Default, Encode)]
pub struct OrderedMap<T>(pub Vec<(String, T)>);

impl<T> OrderedMap<T> {
    /// The entries, in order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &T)> {
        self.0.iter().map(|(name, value)| (name.as_str(), value))
    }

    /// The entry named `name`.
    pub fn get(&self, name: &str) -> Option<&T> {
        self.0
            .iter()
            .find(|(entry, _)| entry == name)
            .map(|(_, value)| value)
    }

    /// How many entries the map holds.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether the map holds no entry.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl<T> FromIterator<(String, T)> for OrderedMap<T> {
    fn from_iter<I: IntoIterator<Item = (String, T)>>(iter: I) -> Self {
        OrderedMap(iter.into_iter().collect())
    }
}

/// Refuses decoded `entries` that name one entry twice.
fn decoded_map<T>(entries: Vec<(String, T)>) -> Result<OrderedMap<T>, DecodeError> {
    let mut names = BTreeSet::new();
    for (name, _) in &entries {
        if !names.insert(name.as_str()) {
            return Err(DecodeError::OtherString(format!(
                "a map of a document type definition names `{name}` twice"
            )));
        }
    }
    Ok(OrderedMap(entries))
}

impl<Context, T: Decode<Context>> Decode<Context> for OrderedMap<T> {
    fn decode<D: Decoder<Context = Context>>(decoder: &mut D) -> Result<Self, DecodeError> {
        decoded_map(Vec::<(String, T)>::decode(decoder)?)
    }
}

impl<'de, Context, T: BorrowDecode<'de, Context>> BorrowDecode<'de, Context> for OrderedMap<T> {
    fn borrow_decode<D: BorrowDecoder<'de, Context = Context>>(
        decoder: &mut D,
    ) -> Result<Self, DecodeError> {
        decoded_map(Vec::<(String, T)>::borrow_decode(decoder)?)
    }
}

impl<Context, T: DecodeUntrusted<Context>> DecodeUntrusted<Context> for OrderedMap<T> {
    fn decode_untrusted<D: UntrustedDecoder<Context = Context>>(
        decoder: &mut D,
    ) -> Result<Self, DecodeError> {
        decoded_map(Vec::<(String, T)>::decode_untrusted(decoder)?)
    }
}

impl<'de, Context, T: BorrowDecodeUntrusted<'de, Context>> BorrowDecodeUntrusted<'de, Context>
    for OrderedMap<T>
{
    fn borrow_decode_untrusted<D: BorrowUntrustedDecoder<'de, Context = Context>>(
        decoder: &mut D,
    ) -> Result<Self, DecodeError> {
        decoded_map(Vec::<(String, T)>::borrow_decode_untrusted(decoder)?)
    }
}

impl<T: Serialize> Serialize for OrderedMap<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (name, value) in &self.0 {
            map.serialize_entry(name, value)?;
        }
        map.end()
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for OrderedMap<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct OrderedMapVisitor<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for OrderedMapVisitor<T> {
            type Value = OrderedMap<T>;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("a map of names, none written twice")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Self::Value, A::Error> {
                let mut entries: Vec<(String, T)> =
                    Vec::with_capacity(access.size_hint().unwrap_or(0).min(256));
                while let Some(name) = access.next_key::<String>()? {
                    if entries.iter().any(|(entry, _)| *entry == name) {
                        return Err(A::Error::custom(format!("`{name}` is written twice")));
                    }
                    entries.push((name, access.next_value()?));
                }
                Ok(OrderedMap(entries))
            }
        }

        deserializer.deserialize_map(OrderedMapVisitor(PhantomData))
    }
}

/// One value, or a list of them: the keywords that take a name or several
/// (`"terminal": "a"`, `"terminal": ["a", "b"]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[serde(untagged)]
pub enum OneOrMany<T> {
    /// One value, written on its own.
    One(T),
    /// A list of values.
    Many(Vec<T>),
}

impl<T> OneOrMany<T> {
    /// The values, however they were written.
    pub fn as_slice(&self) -> &[T] {
        match self {
            OneOrMany::One(value) => std::slice::from_ref(value),
            OneOrMany::Many(values) => values,
        }
    }
}

/// An integer a keyword takes as a literal, of either sign.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted,
)]
#[serde(untagged)]
pub enum Integer {
    /// Zero or more.
    Unsigned(u64),
    /// Below zero.
    Signed(i64),
}

/// A number a keyword takes as a literal: a bound, a divisor.
#[derive(
    Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted,
)]
#[serde(untagged)]
pub enum Number {
    /// An integer of zero or more.
    Unsigned(u64),
    /// An integer below zero.
    Signed(i64),
    /// A number written with a fraction or an exponent.
    Float(f64),
}

/// A literal a comparison takes: a boolean, an integer or a text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[serde(untagged)]
pub enum Scalar {
    /// `true` or `false`.
    Boolean(bool),
    /// An integer.
    Integer(Integer),
    /// A text.
    Text(String),
}

/// A literal a rule lists a value among: an integer or a text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[serde(untagged)]
pub enum IntegerOrText {
    /// An integer.
    Integer(Integer),
    /// A text.
    Text(String),
}

/// A value written as `{ "const": ... }`, which sets a literal apart from the name of a property
/// where a keyword takes either.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[serde(deny_unknown_fields)]
pub struct Constant<T> {
    /// The literal.
    #[serde(rename = "const")]
    pub constant: T,
}

/// A value where a keyword takes the name of a property or a literal written as
/// `{ "const": ... }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[serde(untagged)]
pub enum NameOrConstant<T> {
    /// The name of a property, or of a system value such as `$ownerId`.
    Name(String),
    /// A literal.
    Constant(Constant<T>),
}

/// A keyword whose only value is `true`: it is written to say so, and never to deny it
/// (`"byteArray": true`, `"consume": true`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Encode, Decode, DecodeUntrusted)]
pub struct Always;

impl Serialize for Always {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bool(true)
    }
}

impl<'de> Deserialize<'de> for Always {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if bool::deserialize(deserializer)? {
            Ok(Always)
        } else {
            Err(D::Error::custom("the keyword only takes `true`"))
        }
    }
}

/// A keyword whose only value is `false`: `"additionalProperties": false`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Encode, Decode, DecodeUntrusted)]
pub struct Never;

impl Serialize for Never {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bool(false)
    }
}

impl<'de> Deserialize<'de> for Never {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if bool::deserialize(deserializer)? {
            Err(D::Error::custom("the keyword only takes `false`"))
        } else {
            Ok(Never)
        }
    }
}

/// The one value the `type` of a document type takes: `"object"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Encode, Decode, DecodeUntrusted)]
pub struct ObjectType;

impl Serialize for ObjectType {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str("object")
    }
}

impl<'de> Deserialize<'de> for ObjectType {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match String::deserialize(deserializer)?.as_str() {
            "object" => Ok(ObjectType),
            other => Err(D::Error::custom(format!(
                "a document type is an `object`, not `{other}`"
            ))),
        }
    }
}

/// A map of one entry, written as `{ "<name>": <value> }`: an index property with its order, a
/// `chooseFirst` ordering.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
pub struct Single<T> {
    /// The entry's name.
    pub name: String,
    /// The entry's value.
    pub value: T,
}

impl<T: Serialize> Serialize for Single<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(1))?;
        map.serialize_entry(&self.name, &self.value)?;
        map.end()
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Single<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let OrderedMap(mut entries) = OrderedMap::<T>::deserialize(deserializer)?;
        match (entries.pop(), entries.is_empty()) {
            (Some((name, value)), true) => Ok(Single { name, value }),
            _ => Err(D::Error::custom("expected a map of exactly one entry")),
        }
    }
}

/// Reads a keyword that is present as its value, `null` included: an `Option` on its own reads
/// a `null` as the keyword left out, and `"const": null` is not that.
pub(super) fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}
