//! The rule language of `propertyConstraints`, `deleteConstraints`, `retractedWhen` and the
//! `when` of an `immutable` entry: a rule is one condition, over values the document holds, the
//! values of its stored version, or values of a document one of its references finds.
//!
//! A condition and an operation are each written as an object of one key, which names it. The
//! order of the variants below is their encoding: a new one is only ever added at the end.

use super::keywords::keywords;
use super::nested::Nested;
use super::shapes::shapes;
use super::support::{Constant, Integer, IntegerOrText, OrderedMap, Single};
use bincode::{Decode, DecodeUntrusted, Encode};
use serde::de::value::{F64Deserializer, I64Deserializer, MapAccessDeserializer, U64Deserializer};
use serde::de::{MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use std::fmt;

/// One condition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(test, derive(strum::VariantNames))]
#[serde(rename_all = "camelCase")]
pub enum Rule {
    /// `{ "equal": [a, b] }`.
    Equal(Expression, Expression),
    /// `{ "notEqual": [a, b] }`.
    NotEqual(Expression, Expression),
    /// `{ "lessThan": [a, b] }`.
    LessThan(Expression, Expression),
    /// `{ "lessThanOrEqual": [a, b] }`.
    LessThanOrEqual(Expression, Expression),
    /// `{ "greaterThan": [a, b] }`.
    GreaterThan(Expression, Expression),
    /// `{ "greaterThanOrEqual": [a, b] }`.
    GreaterThanOrEqual(Expression, Expression),
    /// `{ "in": [a, [literals]] }`.
    In(Expression, Vec<IntegerOrText>),
    /// `{ "notIn": [a, [literals]] }`.
    NotIn(Expression, Vec<IntegerOrText>),
    /// `{ "startsWith": [a, b] }`.
    StartsWith(Expression, Expression),
    /// `{ "endsWith": [a, b] }`.
    EndsWith(Expression, Expression),
    /// `{ "contains": [property, a] }`.
    Contains(RulePath, Expression),
    /// `{ "present": property }`.
    Present(RulePath),
    /// `{ "absent": property }`.
    Absent(RulePath),
    /// `{ "anyOf": [rules] }`.
    AnyOf(Vec<Nested<Rule>>),
    /// `{ "allOf": [rules] }`.
    AllOf(Vec<Nested<Rule>>),
    /// `{ "not": rule }`.
    Not(Box<Nested<Rule>>),
    /// `{ "ifThen": [condition, consequence] }`.
    IfThen(Box<Nested<Rule>>, Box<Nested<Rule>>),
    /// `{ "ifThenElse": [condition, consequence, alternative] }`.
    IfThenElse(Box<Nested<Rule>>, Box<Nested<Rule>>, Box<Nested<Rule>>),
}

shapes! {
    /// A value a rule computes: an integer, a property, or an operation.
    "an integer, a property or an operation"
    pub enum Expression {
        /// An integer literal.
        number => Integer(Integer),
        /// A property of the document, of its stored version (`$old.`), or a system value.
        str => Property(String),
        /// An operation, written as an object of one key.
        map => Operation(Operation),
    }
}

shapes! {
    /// A property a rule reads: a path of the document, maybe of its stored version, or a property
    /// of the document a reference finds.
    "a property or a referenced property"
    pub enum RulePath {
        /// A path of the document.
        str => Property(String),
        /// `{ "referenced": [reference, property] }`.
        map => Referenced(ReferencedRead),
    }
}

keywords! {
    /// A property of the document a reference finds, written as an object.
    pub struct ReferencedRead {
        always {
            /// The reference property, then the property read of the document it finds.
            "referenced" => referenced: (String, String),
        }
    }
}

/// An operation of an expression.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(test, derive(strum::VariantNames))]
#[serde(rename_all = "camelCase")]
pub enum Operation {
    /// `{ "referenced": [reference, property] }`.
    Referenced(String, String),
    /// `{ "ifAbsent": [property, default] }`.
    IfAbsent(RulePath, IntegerOrText),
    /// `{ "add": [a, b, ...] }`.
    Add(Vec<Nested<Expression>>),
    /// `{ "multiply": [a, b, ...] }`.
    Multiply(Vec<Nested<Expression>>),
    /// `{ "subtract": [a, b] }`.
    Subtract(Box<Nested<Expression>>, Box<Nested<Expression>>),
    /// `{ "divide": [a, b] }`.
    Divide(Box<Nested<Expression>>, Box<Nested<Expression>>),
    /// `{ "modulo": [a, b] }`.
    Modulo(Box<Nested<Expression>>, Box<Nested<Expression>>),
    /// `{ "power": [a, b] }`.
    Power(Box<Nested<Expression>>, Box<Nested<Expression>>),
    /// `{ "min": [a, b, ...] }`.
    Min(Vec<Nested<Expression>>),
    /// `{ "max": [a, b, ...] }`.
    Max(Vec<Nested<Expression>>),
    /// `{ "abs": a }`.
    Abs(Box<Nested<Expression>>),
    /// `{ "length": property }`.
    Length(RulePath),
    /// `{ "byteLength": property }`.
    ByteLength(RulePath),
    /// `{ "count": property }`.
    Count(RulePath),
    /// `{ "countPresent": [properties] }`.
    CountPresent(Vec<RulePath>),
    /// `{ "byteAt": [property, index] }`.
    ByteAt(RulePath, Integer),
    /// `{ "countOf": [document type] }` or `{ "countOf": [document type, filter] }`.
    CountOf(CountOf),
    /// `{ "sumOf": [document type, property] }`, with a filter or without.
    SumOf(SumOf),
    /// `{ "const": text }`.
    Const(String),
}

/// The operands of `countOf`.
#[derive(Debug, Clone, PartialEq, Serialize, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(test, derive(strum::VariantNames))]
#[serde(untagged)]
pub enum CountOf {
    /// Every document of the type.
    Every((String,)),
    /// The documents of the type the filter keeps.
    Filtered(String, AggregateFilter),
}

/// The operands of `sumOf`.
#[derive(Debug, Clone, PartialEq, Serialize, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(test, derive(strum::VariantNames))]
#[serde(untagged)]
pub enum SumOf {
    /// The property summed over every document of the type.
    Every(String, String),
    /// The property summed over the documents of the type the filter keeps.
    Filtered(String, String, AggregateFilter),
}

/// Reads the operands of an aggregate: `names` names, then a filter or nothing, then the end.
fn aggregate_operands<'de, A: SeqAccess<'de>, const NAMES: usize>(
    mut access: A,
) -> Result<([String; NAMES], Option<AggregateFilter>), A::Error> {
    let mut names: [String; NAMES] = std::array::from_fn(|_| String::new());
    for (index, name) in names.iter_mut().enumerate() {
        *name = access
            .next_element()?
            .ok_or_else(|| serde::de::Error::invalid_length(index, &"more operands"))?;
    }
    let filter = access.next_element()?;
    if access.next_element::<serde::de::IgnoredAny>()?.is_some() {
        return Err(serde::de::Error::invalid_length(
            NAMES + 2,
            &"no operand after the filter",
        ));
    }
    Ok((names, filter))
}

impl<'de> Deserialize<'de> for CountOf {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct CountOfVisitor;

        impl<'de> Visitor<'de> for CountOfVisitor {
            type Value = CountOf;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("a document type, then a filter or nothing")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, access: A) -> Result<CountOf, A::Error> {
                let ([document_type], filter) = aggregate_operands(access)?;
                Ok(match filter {
                    None => CountOf::Every((document_type,)),
                    Some(filter) => CountOf::Filtered(document_type, filter),
                })
            }
        }

        deserializer.deserialize_seq(CountOfVisitor)
    }
}

impl<'de> Deserialize<'de> for SumOf {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SumOfVisitor;

        impl<'de> Visitor<'de> for SumOfVisitor {
            type Value = SumOf;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("a document type and a property, then a filter or nothing")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, access: A) -> Result<SumOf, A::Error> {
                let ([document_type, property], filter) = aggregate_operands(access)?;
                Ok(match filter {
                    None => SumOf::Every(document_type, property),
                    Some(filter) => SumOf::Filtered(document_type, property, filter),
                })
            }
        }

        deserializer.deserialize_seq(SumOfVisitor)
    }
}

/// The filter of a `countOf` or `sumOf`: properties of the counted type, each bound to a value.
pub type AggregateFilter = OrderedMap<AggregateBinding>;

/// What a filter binds a property of the counted type to.
#[derive(Debug, Clone, PartialEq, Serialize, Encode, Decode, DecodeUntrusted)]
#[cfg_attr(test, derive(strum::VariantNames))]
#[serde(untagged)]
pub enum AggregateBinding {
    /// An integer literal.
    Integer(Integer),
    /// A property of the document, `$ownerId` or `$id`.
    Property(String),
    /// `{ "in": property }`: any element of a typed array of the document.
    Elements(ElementsOf),
    /// `{ "const": text }`.
    Constant(Constant<String>),
}

impl<'de> Deserialize<'de> for AggregateBinding {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct BindingVisitor;

        impl<'de> Visitor<'de> for BindingVisitor {
            type Value = AggregateBinding;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str(
                    "an integer, a property, `{ \"in\": property }` or `{ \"const\": text }`",
                )
            }

            fn visit_u64<E: serde::de::Error>(self, integer: u64) -> Result<AggregateBinding, E> {
                Integer::deserialize(U64Deserializer::new(integer)).map(AggregateBinding::Integer)
            }

            fn visit_i64<E: serde::de::Error>(self, integer: i64) -> Result<AggregateBinding, E> {
                Integer::deserialize(I64Deserializer::new(integer)).map(AggregateBinding::Integer)
            }

            fn visit_f64<E: serde::de::Error>(self, number: f64) -> Result<AggregateBinding, E> {
                Integer::deserialize(F64Deserializer::new(number)).map(AggregateBinding::Integer)
            }

            fn visit_str<E: serde::de::Error>(self, name: &str) -> Result<AggregateBinding, E> {
                Ok(AggregateBinding::Property(name.to_string()))
            }

            fn visit_map<A: MapAccess<'de>>(self, access: A) -> Result<AggregateBinding, A::Error> {
                // Both objects hold one entry, a text: its key says which it is
                let Single { name, value } =
                    Single::<String>::deserialize(MapAccessDeserializer::new(access))?;
                match name.as_str() {
                    "in" => Ok(AggregateBinding::Elements(ElementsOf { array: value })),
                    "const" => Ok(AggregateBinding::Constant(Constant { constant: value })),
                    other => Err(serde::de::Error::unknown_field(other, &["in", "const"])),
                }
            }
        }

        deserializer.deserialize_any(BindingVisitor)
    }
}

keywords! {
    /// Any element of a typed array, written as an object.
    pub struct ElementsOf {
        always {
            /// The typed array property.
            "in" => array: String,
        }
    }
}
