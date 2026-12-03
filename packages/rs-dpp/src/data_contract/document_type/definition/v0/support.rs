//! The small shapes the definition's keywords share: maps that keep the order they were written
//! in, a value that is one thing or a list of them, and the literals a keyword takes.
//!
//! A value of these types has one form as bytes: a map never names an entry twice, an integer
//! below zero is the only one written signed, and a number written with a fraction is finite.
//! Each is held to that where it is built, read from JSON or decoded.

use super::shapes::shapes;
use crate::data_contract::document_type::property_constraints::whole_integer;
use bincode::error::DecodeError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_value::Value;
use serde::de::value::{MapAccessDeserializer, SeqAccessDeserializer, StrDeserializer};
use serde::de::{Error as _, MapAccess, SeqAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::marker::PhantomData;

/// Implements the four decoders of `$name` as those of `$inner`, held to `$check`.
macro_rules! checked_decoders {
    ($name:ty, $inner:ty, $check:path $(, $param:ident)?) => {
        impl<Context $(, $param: bincode::Decode<Context>)?> bincode::Decode<Context> for $name {
            fn decode<D: bincode::de::Decoder<Context = Context>>(
                decoder: &mut D,
            ) -> Result<Self, DecodeError> {
                $check(<$inner as bincode::Decode<Context>>::decode(decoder)?)
            }
        }

        impl<'de, Context $(, $param: bincode::BorrowDecode<'de, Context>)?>
            bincode::BorrowDecode<'de, Context> for $name
        {
            fn borrow_decode<D: bincode::de::BorrowDecoder<'de, Context = Context>>(
                decoder: &mut D,
            ) -> Result<Self, DecodeError> {
                $check(<$inner as bincode::BorrowDecode<'de, Context>>::borrow_decode(decoder)?)
            }
        }

        impl<Context $(, $param: bincode::DecodeUntrusted<Context>)?>
            bincode::DecodeUntrusted<Context> for $name
        {
            fn decode_untrusted<D: bincode::de::UntrustedDecoder<Context = Context>>(
                decoder: &mut D,
            ) -> Result<Self, DecodeError> {
                $check(<$inner as bincode::DecodeUntrusted<Context>>::decode_untrusted(decoder)?)
            }
        }

        impl<'de, Context $(, $param: bincode::BorrowDecodeUntrusted<'de, Context>)?>
            bincode::BorrowDecodeUntrusted<'de, Context> for $name
        {
            fn borrow_decode_untrusted<
                D: bincode::de::BorrowUntrustedDecoder<'de, Context = Context>,
            >(
                decoder: &mut D,
            ) -> Result<Self, DecodeError> {
                $check(
                    <$inner as bincode::BorrowDecodeUntrusted<'de, Context>>::borrow_decode_untrusted(
                        decoder,
                    )?,
                )
            }
        }
    };
}

/// The decoding error of a value that has another form.
fn other_form(message: String) -> DecodeError {
    DecodeError::OtherString(format!("document type definition: {message}"))
}

/// `error`, met while reading what `key` holds, saying so: the keys that lead to a value that
/// does not read are joined into the path to it, as `` at `properties.label.maxLength` ``.
pub(super) fn located<E: serde::de::Error>(key: &str, error: E) -> E {
    let message = error.to_string();
    match message.strip_prefix("at `") {
        Some(below) => E::custom(format!("at `{key}.{below}")),
        None => E::custom(format!("at `{key}`: {message}")),
    }
}

/// A map in the order it was written. A document schema is read in that order in places (an
/// object stores its members in the order its `properties` lists them), so the definition keeps
/// it wherever a schema holds a map of names. No name is written twice: a map is built from
/// entries that name each once ([`OrderedMap::try_from_entries`]), and one read from JSON or
/// decoded from bytes that names an entry twice is refused.
#[derive(Debug, Clone, PartialEq, Encode)]
pub struct OrderedMap<T>(Vec<(String, T)>);

impl<T> Default for OrderedMap<T> {
    fn default() -> Self {
        OrderedMap(Vec::new())
    }
}

impl<T> OrderedMap<T> {
    /// The map of `entries`, in their order. Refuses entries that name one twice, with the name.
    pub fn try_from_entries(entries: Vec<(String, T)>) -> Result<Self, String> {
        let mut names = BTreeSet::new();
        for (name, _) in &entries {
            if !names.insert(name.as_str()) {
                return Err(name.clone());
            }
        }
        Ok(OrderedMap(entries))
    }

    /// The entries, in order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &T)> {
        self.0.iter().map(|(name, value)| (name.as_str(), value))
    }

    /// The entries, in order, the map given up.
    pub fn into_entries(self) -> Vec<(String, T)> {
        self.0
    }

    /// The entry at `index`, in the order of the entries.
    pub fn get_at(&self, index: usize) -> Option<(&str, &T)> {
        self.0
            .get(index)
            .map(|(name, value)| (name.as_str(), value))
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

/// The map decoded `entries` make.
fn decoded_ordered_map<T>(entries: Vec<(String, T)>) -> Result<OrderedMap<T>, DecodeError> {
    OrderedMap::try_from_entries(entries)
        .map_err(|name| other_form(format!("a map names `{name}` twice")))
}

checked_decoders!(OrderedMap<T>, Vec<(String, T)>, decoded_ordered_map, T);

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
                let mut names = BTreeSet::new();
                while let Some(name) = access.next_key::<String>()? {
                    if !names.insert(name.clone()) {
                        return Err(A::Error::custom(format!("`{name}` is written twice")));
                    }
                    let value = access.next_value().map_err(|error| located(&name, error))?;
                    entries.push((name, value));
                }
                Ok(OrderedMap(entries))
            }
        }

        deserializer.deserialize_map(OrderedMapVisitor(PhantomData))
    }
}

/// A map in the order of its names, as a contract holds its `$defs`. Its bytes are its entries
/// in that order, and decoding refuses entries in any other order, a name repeated included.
#[derive(Debug, Clone, PartialEq, Encode)]
pub struct SortedMap<T>(BTreeMap<String, T>);

impl<T> SortedMap<T> {
    /// The entries, in the order of their names.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &T)> {
        self.0.iter().map(|(name, value)| (name.as_str(), value))
    }

    /// The entry named `name`.
    pub fn get(&self, name: &str) -> Option<&T> {
        self.0.get(name)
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

impl<T> From<BTreeMap<String, T>> for SortedMap<T> {
    fn from(map: BTreeMap<String, T>) -> Self {
        SortedMap(map)
    }
}

/// The map decoded `entries` make.
fn decoded_sorted_map<T>(entries: Vec<(String, T)>) -> Result<SortedMap<T>, DecodeError> {
    let mut map = BTreeMap::new();
    let mut last: Option<String> = None;
    for (name, value) in entries {
        if last.as_ref().is_some_and(|last| *last >= name) {
            return Err(other_form(format!(
                "a map of definitions names `{name}` out of order or twice"
            )));
        }
        last = Some(name.clone());
        map.insert(name, value);
    }
    Ok(SortedMap(map))
}

checked_decoders!(SortedMap<T>, Vec<(String, T)>, decoded_sorted_map, T);

/// The 32 bytes of an identifier, which a schema writes as a list of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, DecodeUntrusted)]
pub struct Bytes32(pub [u8; 32]);

impl Serialize for Bytes32 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter())
    }
}

impl<'de> Deserialize<'de> for Bytes32 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let bytes = Vec::<u8>::deserialize(deserializer)?;
        <[u8; 32]>::try_from(bytes.as_slice())
            .map(Bytes32)
            .map_err(|_| D::Error::custom(format!("{} bytes are not the 32 of an id", bytes.len())))
    }
}

/// One value, or a list of them: the keywords that take a name or several
/// (`"terminal": "a"`, `"terminal": ["a", "b"]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(test, derive(strum::VariantNames))]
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

impl<'de, T: Deserialize<'de>> Deserialize<'de> for OneOrMany<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct OneOrManyVisitor<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for OneOrManyVisitor<T> {
            type Value = OneOrMany<T>;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("a name or a list of names")
            }

            fn visit_str<E: serde::de::Error>(self, name: &str) -> Result<Self::Value, E> {
                T::deserialize(StrDeserializer::new(name)).map(OneOrMany::One)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, access: A) -> Result<Self::Value, A::Error> {
                Vec::<T>::deserialize(SeqAccessDeserializer::new(access)).map(OneOrMany::Many)
            }
        }

        deserializer.deserialize_any(OneOrManyVisitor(PhantomData))
    }
}

/// An integer below zero. An integer of zero or more is written unsigned, so every integer has
/// one form.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Serialize)]
#[serde(transparent)]
pub struct Negative(i64);

impl Negative {
    /// `integer`, when it is below zero.
    pub fn new(integer: i64) -> Option<Self> {
        (integer < 0).then_some(Negative(integer))
    }

    /// The integer.
    pub fn get(self) -> i64 {
        self.0
    }
}

/// The negative integer decoded `integer` is.
fn decoded_negative(integer: i64) -> Result<Negative, DecodeError> {
    Negative::new(integer).ok_or_else(|| {
        other_form(format!(
            "{integer} is written signed, and is not below zero"
        ))
    })
}

checked_decoders!(Negative, i64, decoded_negative);

impl<'de> Deserialize<'de> for Negative {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let integer = i64::deserialize(deserializer)?;
        Negative::new(integer)
            .ok_or_else(|| D::Error::custom(format!("{integer} is not an integer below zero")))
    }
}

/// A number written with a fraction or an exponent. It is finite: JSON writes no other. Two are
/// equal when they are written the same, so `0.0` and `-0.0`, which a schema can tell apart and
/// whose bytes differ, are two numbers.
#[derive(Debug, Clone, Copy, Encode, Serialize)]
#[serde(transparent)]
pub struct Finite(f64);

impl PartialEq for Finite {
    fn eq(&self, other: &Self) -> bool {
        self.0.to_bits() == other.0.to_bits()
    }
}

impl Finite {
    /// `number`, when it is finite.
    pub fn new(number: f64) -> Option<Self> {
        number.is_finite().then_some(Finite(number))
    }

    /// The number.
    pub fn get(self) -> f64 {
        self.0
    }
}

/// The finite number decoded `number` is.
fn decoded_finite(number: f64) -> Result<Finite, DecodeError> {
    Finite::new(number).ok_or_else(|| other_form(format!("{number} is not a finite number")))
}

checked_decoders!(Finite, f64, decoded_finite);

impl<'de> Deserialize<'de> for Finite {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let number = f64::deserialize(deserializer)?;
        Finite::new(number)
            .ok_or_else(|| D::Error::custom(format!("{number} is not a finite number")))
    }
}

/// A whole number written with a fraction of zero or an exponent (`3.0`, `1e3`), which the
/// rule language reads as the integer it equals. Kept as written, so the schema written back
/// says what the author wrote. It is within the range of a 128-bit signed integer, the range
/// the rule language reads an integer in (`whole_integer`): past it, a whole number is no
/// integer to a rule.
#[derive(Debug, Clone, Copy, PartialEq, Encode, Serialize)]
#[serde(transparent)]
pub struct Whole(Finite);

impl Whole {
    /// `number`, when the rule language reads an integer from it: it has no fraction and is
    /// within the range of a 128-bit signed integer. The rule language's own reading decides
    /// (`whole_integer`), so the two can not come apart.
    pub fn new(number: f64) -> Option<Self> {
        Finite::new(number)
            .filter(|_| whole_integer(&Value::Float(number)).is_some())
            .map(Whole)
    }

    /// The number.
    pub fn get(self) -> f64 {
        self.0.get()
    }
}

/// The whole number decoded `number` is.
fn decoded_whole(number: f64) -> Result<Whole, DecodeError> {
    Whole::new(number).ok_or_else(|| {
        other_form(format!(
            "{number} is not a whole number in the range of a 128-bit signed integer"
        ))
    })
}

checked_decoders!(Whole, f64, decoded_whole);

/// An integer a rule or a condition takes as a literal: an integer of either sign, or a whole
/// number written as a float, which they read as the integer it equals.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(test, derive(strum::VariantNames))]
#[serde(untagged)]
pub enum Integer {
    /// Zero or more.
    Unsigned(u64),
    /// Below zero.
    Signed(Negative),
    /// A whole number written with a fraction of zero or an exponent.
    Whole(Whole),
}

impl<'de> Deserialize<'de> for Integer {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct IntegerVisitor;

        impl Visitor<'_> for IntegerVisitor {
            type Value = Integer;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("an integer, or a number with no fraction")
            }

            fn visit_u64<E: serde::de::Error>(self, integer: u64) -> Result<Integer, E> {
                Ok(Integer::Unsigned(integer))
            }

            fn visit_i64<E: serde::de::Error>(self, integer: i64) -> Result<Integer, E> {
                Ok(match Negative::new(integer) {
                    Some(negative) => Integer::Signed(negative),
                    None => Integer::Unsigned(integer.unsigned_abs()),
                })
            }

            fn visit_f64<E: serde::de::Error>(self, number: f64) -> Result<Integer, E> {
                Whole::new(number).map(Integer::Whole).ok_or_else(|| {
                    E::custom(format!(
                        "{number} is not a whole number in the range of a 128-bit signed integer"
                    ))
                })
            }
        }

        deserializer.deserialize_any(IntegerVisitor)
    }
}

/// A number a keyword takes as a literal: a bound, a divisor.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(test, derive(strum::VariantNames))]
#[serde(untagged)]
pub enum Number {
    /// An integer of zero or more.
    Unsigned(u64),
    /// An integer below zero.
    Signed(Negative),
    /// A number written with a fraction or an exponent.
    Float(Finite),
}

impl Number {
    /// The number as the value a schema holds for it: an unsigned or a signed integer, or a
    /// float.
    pub(crate) fn to_value(self) -> Value {
        match self {
            Number::Unsigned(integer) => Value::U64(integer),
            Number::Signed(integer) => Value::I64(integer.get()),
            Number::Float(number) => Value::Float(number.get()),
        }
    }
}

impl<'de> Deserialize<'de> for Number {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct NumberVisitor;

        impl Visitor<'_> for NumberVisitor {
            type Value = Number;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("a number")
            }

            fn visit_u64<E: serde::de::Error>(self, integer: u64) -> Result<Number, E> {
                Ok(Number::Unsigned(integer))
            }

            fn visit_i64<E: serde::de::Error>(self, integer: i64) -> Result<Number, E> {
                Ok(match Negative::new(integer) {
                    Some(negative) => Number::Signed(negative),
                    None => Number::Unsigned(integer.unsigned_abs()),
                })
            }

            fn visit_f64<E: serde::de::Error>(self, number: f64) -> Result<Number, E> {
                Finite::new(number)
                    .map(Number::Float)
                    .ok_or_else(|| E::custom(format!("{number} is not a finite number")))
            }
        }

        deserializer.deserialize_any(NumberVisitor)
    }
}

shapes! {
    /// A literal a comparison takes: a boolean, an integer or a text.
    "a boolean, an integer or a text"
    pub enum Scalar {
        /// `true` or `false`.
        bool => Boolean(bool),
        /// An integer.
        number => Integer(Integer),
        /// A text.
        str => Text(String),
    }
}

shapes! {
    /// A literal a rule lists a value among: an integer or a text.
    "an integer or a text"
    pub enum IntegerOrText {
        /// An integer.
        number => Integer(Integer),
        /// A text.
        str => Text(String),
    }
}

/// A value written as `{ "const": ... }`, which sets a literal apart from the name of a property
/// where a keyword takes either.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Encode, Decode, DecodeUntrusted)]
pub struct Constant<T> {
    /// The literal.
    #[serde(rename = "const")]
    pub constant: T,
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Constant<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Read as the map of one entry it is written as: a derived reader would also take a
        // list holding the literal
        let Single { name, value } = Single::<T>::deserialize(deserializer)?;
        if name == "const" {
            Ok(Constant { constant: value })
        } else {
            Err(D::Error::custom(format!(
                "expected `const`, found `{name}`"
            )))
        }
    }
}

/// A value where a keyword takes the name of a property or a literal written as
/// `{ "const": ... }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(test, derive(strum::VariantNames))]
#[serde(untagged)]
pub enum NameOrConstant<T> {
    /// The name of a property, or of a system value such as `$ownerId`.
    Name(String),
    /// A literal.
    Constant(Constant<T>),
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for NameOrConstant<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct NameOrConstantVisitor<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for NameOrConstantVisitor<T> {
            type Value = NameOrConstant<T>;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("a name, or a literal written as `{ \"const\": ... }`")
            }

            fn visit_str<E: serde::de::Error>(self, name: &str) -> Result<Self::Value, E> {
                Ok(NameOrConstant::Name(name.to_string()))
            }

            fn visit_map<A: MapAccess<'de>>(self, access: A) -> Result<Self::Value, A::Error> {
                // Read whole: a constant takes its one entry and refuses any other
                Constant::<T>::deserialize(MapAccessDeserializer::new(access))
                    .map(NameOrConstant::Constant)
            }
        }

        deserializer.deserialize_any(NameOrConstantVisitor(PhantomData))
    }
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

/// A keyword whose only value is `false`: the `additionalProperties` of a document type.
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

#[cfg(test)]
mod tests {
    use super::*;
    use platform_serialization::PLATFORM_BINCODE_CONFIG;
    use serde_json::json;

    fn decoded<T: for<'de> bincode::BorrowDecodeUntrusted<'de, ()>>(
        bytes: &[u8],
    ) -> Result<T, DecodeError> {
        bincode::borrow_decode_from_slice_untrusted::<T, _>(bytes, PLATFORM_BINCODE_CONFIG)
            .map(|(value, _)| value)
    }

    fn encoded<T: Encode>(value: T) -> Vec<u8> {
        bincode::encode_to_vec(value, PLATFORM_BINCODE_CONFIG).expect("encodes")
    }

    fn entries(names: &[&str]) -> Vec<(String, u8)> {
        names.iter().map(|name| (name.to_string(), 1)).collect()
    }

    #[test]
    fn should_hold_an_ordered_map_to_naming_each_entry_once_however_it_is_made() {
        let map = OrderedMap::try_from_entries(entries(&["b", "a"])).expect("expected a map");
        assert_eq!(
            map.iter().map(|(name, _)| name).collect::<Vec<_>>(),
            ["b", "a"]
        );
        assert_eq!(
            decoded::<OrderedMap<u8>>(&encoded(&map)).expect("decodes"),
            map
        );

        assert_eq!(
            OrderedMap::try_from_entries(entries(&["a", "b", "a"])),
            Err("a".to_string())
        );
        let error = decoded::<OrderedMap<u8>>(&encoded(entries(&["a", "b", "a"])))
            .expect_err("expected the repeated name to be refused");
        assert!(error.to_string().contains("names `a` twice"), "{error}");
    }

    #[test]
    fn should_decode_a_sorted_map_only_from_names_in_order() {
        let map: SortedMap<u8> = entries(&["b", "a"])
            .into_iter()
            .collect::<BTreeMap<_, _>>()
            .into();
        assert_eq!(encoded(&map), encoded(entries(&["a", "b"])));
        assert_eq!(
            decoded::<SortedMap<u8>>(&encoded(&map)).expect("decodes"),
            map
        );
        for names in [["b", "a"], ["a", "a"]] {
            let error = decoded::<SortedMap<u8>>(&encoded(entries(&names)))
                .expect_err("expected the names to be refused");
            assert!(
                error.to_string().contains("out of order or twice"),
                "{names:?}: {error}"
            );
        }
    }

    #[test]
    fn should_give_every_integer_and_number_one_form() {
        // Zero or more is unsigned, in JSON and in bytes
        assert_eq!(
            serde_json::from_value::<Integer>(json!(5)).expect("reads"),
            Integer::Unsigned(5)
        );
        assert_eq!(
            serde_json::from_value::<Integer>(json!(-5)).expect("reads"),
            Integer::Signed(Negative::new(-5).expect("below zero"))
        );
        assert_eq!(Negative::new(0), None);
        assert_eq!(Negative::new(5), None);
        let error = decoded::<Negative>(&encoded(5i64)).expect_err("expected 5 to be refused");
        assert!(error.to_string().contains("not below zero"), "{error}");
        assert_eq!(
            decoded::<Negative>(&encoded(-5i64)).expect("decodes").get(),
            -5
        );

        // A whole number written as a float stays one, and is no other integer's form
        assert_eq!(
            serde_json::from_value::<Integer>(json!(3.0)).expect("reads"),
            Integer::Whole(Whole::new(3.0).expect("whole"))
        );
        assert_eq!(
            serde_json::to_value(Integer::Whole(Whole::new(3.0).expect("whole"))).expect("writes"),
            json!(3.0)
        );
        assert!(serde_json::from_value::<Integer>(json!(3.5)).is_err());
        assert_eq!(Whole::new(3.5), None);
        // Past a 128-bit signed integer, a whole number is no integer to a rule
        assert!(Whole::new(-170141183460469231731687303715884105728.0).is_some());
        for number in [1e300, -1e300, 170141183460469231731687303715884105728.0] {
            assert_eq!(Whole::new(number), None, "{number}");
            assert!(serde_json::from_value::<Integer>(json!(number)).is_err());
            assert!(decoded::<Whole>(&encoded(number)).is_err());
        }
        let error = decoded::<Whole>(&encoded(3.5f64)).expect_err("expected 3.5 to be refused");
        assert!(error.to_string().contains("not a whole number"), "{error}");

        // Two numbers are equal when they are written the same
        assert_eq!(Finite::new(0.0), Finite::new(0.0));
        assert_ne!(Finite::new(0.0), Finite::new(-0.0));
        assert_ne!(encoded(Finite::new(0.0)), encoded(Finite::new(-0.0)));

        // A number with a fraction is finite
        assert_eq!(Finite::new(f64::INFINITY), None);
        assert_eq!(Finite::new(f64::NAN), None);
        for number in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
            let error = decoded::<Finite>(&encoded(number)).expect_err("expected it to be refused");
            assert!(error.to_string().contains("not a finite number"), "{error}");
        }
        assert_eq!(
            decoded::<Finite>(&encoded(1.5f64)).expect("decodes").get(),
            1.5
        );
        assert_eq!(
            serde_json::to_value(Number::Float(Finite::new(1.5).expect("finite"))).expect("writes"),
            json!(1.5)
        );
    }

    #[test]
    fn should_read_a_constant_and_a_single_entry_from_an_object_alone() {
        assert_eq!(
            serde_json::from_value::<Constant<String>>(json!({ "const": "a" })).expect("reads"),
            Constant {
                constant: "a".to_string()
            }
        );
        for written in [
            json!(["a"]),
            json!({ "constant": "a" }),
            json!({ "const": "a", "b": 1 }),
        ] {
            assert!(
                serde_json::from_value::<Constant<String>>(written.clone()).is_err(),
                "{written} is refused"
            );
        }
        assert!(serde_json::from_value::<Single<String>>(json!(["a", "b"])).is_err());
    }
}
