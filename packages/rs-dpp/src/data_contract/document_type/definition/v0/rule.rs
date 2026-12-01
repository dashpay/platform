//! The rule language of `propertyConstraints`, `deleteConstraints`, `retractedWhen` and the
//! `when` of an `immutable` entry: a rule is one condition, over values the document holds, the
//! values of its stored version, or values of a document one of its references finds.
//!
//! A condition and an operation are each written as an object of one key, which names it. The
//! order of the variants below is their encoding: a new one is added at the end, in a new
//! generation of the definition.

use super::nested::Nested;
use super::support::{Constant, Integer, IntegerOrText, OrderedMap};
use bincode::{Decode, DecodeUntrusted, Encode};
use serde::{Deserialize, Serialize};

/// One condition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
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

/// A value a rule computes: an integer, a property, or an operation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[serde(untagged)]
pub enum Expression {
    /// An integer literal.
    Integer(Integer),
    /// A property of the document, of its stored version (`$old.`), or a system value.
    Property(String),
    /// An operation, written as an object of one key.
    Operation(Operation),
}

/// A property a rule reads: a path of the document, maybe of its stored version, or a property
/// of the document a reference finds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[serde(untagged)]
pub enum RulePath {
    /// A path of the document.
    Property(String),
    /// `{ "referenced": [reference, property] }`.
    Referenced(ReferencedRead),
}

/// A property of the document a reference finds, written as an object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[serde(deny_unknown_fields)]
pub struct ReferencedRead {
    /// The reference property, then the property read of the document it finds.
    pub referenced: (String, String),
}

/// An operation of an expression.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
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
    ByteAt(RulePath, u64),
    /// `{ "countOf": [document type] }` or `{ "countOf": [document type, filter] }`.
    CountOf(CountOf),
    /// `{ "sumOf": [document type, property] }`, with a filter or without.
    SumOf(SumOf),
    /// `{ "const": text }`.
    Const(String),
}

/// The operands of `countOf`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[serde(untagged)]
pub enum CountOf {
    /// Every document of the type.
    Every((String,)),
    /// The documents of the type the filter keeps.
    Filtered(String, AggregateFilter),
}

/// The operands of `sumOf`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[serde(untagged)]
pub enum SumOf {
    /// The property summed over every document of the type.
    Every(String, String),
    /// The property summed over the documents of the type the filter keeps.
    Filtered(String, String, AggregateFilter),
}

/// The filter of a `countOf` or `sumOf`: properties of the counted type, each bound to a value.
pub type AggregateFilter = OrderedMap<AggregateBinding>;

/// What a filter binds a property of the counted type to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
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

/// Any element of a typed array, written as an object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[serde(deny_unknown_fields)]
pub struct ElementsOf {
    /// The typed array property.
    #[serde(rename = "in")]
    pub array: String,
}
