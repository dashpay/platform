//! The shape a definition is written in as a schema, read off its typed fields.
//!
//! [`DocumentTypeDefinition::to_schema`](crate::data_contract::document_type::definition::DocumentTypeDefinition::to_schema)
//! writes a definition with `serde`: each group of keywords as an object of the keywords it
//! holds, in the order the grammar declares them, each map of names in its order, each list as
//! a list, and every other value as one value. [`WrittenShape`] gives that same shape from the
//! definition itself, without writing anything, for a walk that must judge the schema a
//! definition writes back to and may not read it: the depth, `$ref` cycle and reference walk of
//! registration.
//!
//! Each type of the grammar says how `serde` writes it. The four macros that declare most of
//! them say it for every type they declare; the rest say it below, beside how they are written.
//! A test holds the shape given here to the schema written back, value for value, over every
//! contract of the corpus and every generated document type.

use super::nested::Nested;
use super::property::Literal;
use super::reference::{RequiredCombination, TypeCondition, WhereComparison};
use super::rule::{AggregateBinding, CountOf, Operation, Rule, SumOf};
use super::support::{
    Always, Bytes32, Constant, Finite, Integer, NameOrConstant, Negative, Never, Number,
    ObjectType, OneOrMany, OrderedMap, Single, SortedMap, Whole,
};

/// A value of the schema a definition writes back to, as the definition gives it.
pub(crate) enum Written<'a> {
    /// A value holding no other: a number, a boolean, `null`, or a text, which it holds.
    Scalar(Option<&'a str>),
    /// An object, its entries in the order they are written.
    Map(Vec<(&'a str, Written<'a>)>),
    /// A list.
    Array(Vec<Written<'a>>),
    /// The value a typed field is written as, read when it is needed.
    Of(&'a dyn WrittenShape),
}

impl<'a> Written<'a> {
    /// This value with the typed field it stands for read: a scalar, a map or a list. A typed
    /// field gives a value one level of its own type deeper at most, so this ends.
    pub(crate) fn read(self) -> Written<'a> {
        let mut written = self;
        while let Written::Of(field) = written {
            written = field.written();
        }
        written
    }
}

/// A value of the grammar, as it is written in the schema a definition writes back to.
pub(crate) trait WrittenShape {
    /// How the value is written.
    fn written(&self) -> Written<'_>;
}

/// The value written as a `serde` sequence of `fields`: a list.
pub(crate) fn list<'a>(fields: &[&'a dyn WrittenShape]) -> Written<'a> {
    Written::Array(fields.iter().map(|field| Written::Of(*field)).collect())
}

/// The value written as an object of one entry, `name`, holding `value`: a variant of an
/// enumeration `serde` tags externally.
pub(crate) fn tagged<'a>(name: &'a str, value: Written<'a>) -> Written<'a> {
    Written::Map(vec![(name, value)])
}

macro_rules! scalars {
    ($($scalar:ty),+) => {
        $(
            impl WrittenShape for $scalar {
                fn written(&self) -> Written<'_> {
                    Written::Scalar(None)
                }
            }
        )+
    };
}

scalars!(bool, u8, u16, u32, u64, i64, f64, Negative, Finite, Whole, Always, Never);

impl WrittenShape for String {
    fn written(&self) -> Written<'_> {
        Written::Scalar(Some(self))
    }
}

impl WrittenShape for ObjectType {
    fn written(&self) -> Written<'_> {
        Written::Scalar(Some("object"))
    }
}

impl<T: WrittenShape> WrittenShape for Box<T> {
    fn written(&self) -> Written<'_> {
        (**self).written()
    }
}

impl<T: WrittenShape> WrittenShape for Nested<T> {
    fn written(&self) -> Written<'_> {
        self.0.written()
    }
}

impl<T: WrittenShape> WrittenShape for Vec<T> {
    fn written(&self) -> Written<'_> {
        Written::Array(
            self.iter()
                .map(|value| Written::Of(value as &dyn WrittenShape))
                .collect(),
        )
    }
}

impl<A: WrittenShape> WrittenShape for (A,) {
    fn written(&self) -> Written<'_> {
        list(&[&self.0])
    }
}

impl<A: WrittenShape, B: WrittenShape> WrittenShape for (A, B) {
    fn written(&self) -> Written<'_> {
        list(&[&self.0, &self.1])
    }
}

impl<T: WrittenShape> WrittenShape for OrderedMap<T> {
    fn written(&self) -> Written<'_> {
        Written::Map(
            self.iter()
                .map(|(name, value)| (name, Written::Of(value as &dyn WrittenShape)))
                .collect(),
        )
    }
}

impl<T: WrittenShape> WrittenShape for SortedMap<T> {
    fn written(&self) -> Written<'_> {
        Written::Map(
            self.iter()
                .map(|(name, value)| (name, Written::Of(value as &dyn WrittenShape)))
                .collect(),
        )
    }
}

impl WrittenShape for Bytes32 {
    fn written(&self) -> Written<'_> {
        Written::Array(
            self.0
                .iter()
                .map(|byte| Written::Of(byte as &dyn WrittenShape))
                .collect(),
        )
    }
}

impl<T: WrittenShape> WrittenShape for OneOrMany<T> {
    fn written(&self) -> Written<'_> {
        match self {
            OneOrMany::One(value) => value.written(),
            OneOrMany::Many(values) => values.written(),
        }
    }
}

impl WrittenShape for Integer {
    fn written(&self) -> Written<'_> {
        Written::Scalar(None)
    }
}

impl WrittenShape for Number {
    fn written(&self) -> Written<'_> {
        Written::Scalar(None)
    }
}

impl<T: WrittenShape> WrittenShape for Constant<T> {
    fn written(&self) -> Written<'_> {
        Written::Map(vec![("const", Written::Of(&self.constant))])
    }
}

impl<T: WrittenShape> WrittenShape for NameOrConstant<T> {
    fn written(&self) -> Written<'_> {
        match self {
            NameOrConstant::Name(name) => name.written(),
            NameOrConstant::Constant(constant) => constant.written(),
        }
    }
}

impl<T: WrittenShape> WrittenShape for Single<T> {
    fn written(&self) -> Written<'_> {
        Written::Map(vec![(self.name.as_str(), Written::Of(&self.value))])
    }
}

// The enumerations `serde` tags externally: a variant is an object of one entry, its name in
// camel case, holding the variant's one field, or the list of its fields

impl WrittenShape for Rule {
    fn written(&self) -> Written<'_> {
        match self {
            Rule::Equal(a, b) => tagged("equal", list(&[a, b])),
            Rule::NotEqual(a, b) => tagged("notEqual", list(&[a, b])),
            Rule::LessThan(a, b) => tagged("lessThan", list(&[a, b])),
            Rule::LessThanOrEqual(a, b) => tagged("lessThanOrEqual", list(&[a, b])),
            Rule::GreaterThan(a, b) => tagged("greaterThan", list(&[a, b])),
            Rule::GreaterThanOrEqual(a, b) => tagged("greaterThanOrEqual", list(&[a, b])),
            Rule::In(a, values) => tagged("in", list(&[a, values])),
            Rule::NotIn(a, values) => tagged("notIn", list(&[a, values])),
            Rule::StartsWith(a, b) => tagged("startsWith", list(&[a, b])),
            Rule::EndsWith(a, b) => tagged("endsWith", list(&[a, b])),
            Rule::Contains(path, a) => tagged("contains", list(&[path, a])),
            Rule::Present(path) => tagged("present", Written::Of(path)),
            Rule::Absent(path) => tagged("absent", Written::Of(path)),
            Rule::AnyOf(rules) => tagged("anyOf", Written::Of(rules)),
            Rule::AllOf(rules) => tagged("allOf", Written::Of(rules)),
            Rule::Not(rule) => tagged("not", Written::Of(rule)),
            Rule::IfThen(condition, consequence) => {
                tagged("ifThen", list(&[condition, consequence]))
            }
            Rule::IfThenElse(condition, consequence, alternative) => {
                tagged("ifThenElse", list(&[condition, consequence, alternative]))
            }
        }
    }
}

impl WrittenShape for Operation {
    fn written(&self) -> Written<'_> {
        match self {
            Operation::Referenced(reference, property) => {
                tagged("referenced", list(&[reference, property]))
            }
            Operation::IfAbsent(path, default) => tagged("ifAbsent", list(&[path, default])),
            Operation::Add(operands) => tagged("add", Written::Of(operands)),
            Operation::Multiply(operands) => tagged("multiply", Written::Of(operands)),
            Operation::Subtract(a, b) => tagged("subtract", list(&[a, b])),
            Operation::Divide(a, b) => tagged("divide", list(&[a, b])),
            Operation::Modulo(a, b) => tagged("modulo", list(&[a, b])),
            Operation::Power(a, b) => tagged("power", list(&[a, b])),
            Operation::Min(operands) => tagged("min", Written::Of(operands)),
            Operation::Max(operands) => tagged("max", Written::Of(operands)),
            Operation::Abs(operand) => tagged("abs", Written::Of(operand)),
            Operation::Length(path) => tagged("length", Written::Of(path)),
            Operation::ByteLength(path) => tagged("byteLength", Written::Of(path)),
            Operation::Count(path) => tagged("count", Written::Of(path)),
            Operation::CountPresent(paths) => tagged("countPresent", Written::Of(paths)),
            Operation::ByteAt(path, index) => tagged("byteAt", list(&[path, index])),
            Operation::CountOf(operands) => tagged("countOf", Written::Of(operands)),
            Operation::SumOf(operands) => tagged("sumOf", Written::Of(operands)),
            Operation::Const(text) => tagged("const", Written::Of(text)),
        }
    }
}

impl WrittenShape for WhereComparison {
    fn written(&self) -> Written<'_> {
        match self {
            WhereComparison::Const(literal) => tagged("const", Written::Of(literal)),
            WhereComparison::NotEqual(value) => tagged("notEqual", Written::Of(value)),
            WhereComparison::In(literals) => tagged("in", Written::Of(literals)),
            WhereComparison::GreaterThan(bound) => tagged("greaterThan", Written::Of(bound)),
            WhereComparison::GreaterThanOrEqual(bound) => {
                tagged("greaterThanOrEqual", Written::Of(bound))
            }
            WhereComparison::LessThan(bound) => tagged("lessThan", Written::Of(bound)),
            WhereComparison::LessThanOrEqual(bound) => {
                tagged("lessThanOrEqual", Written::Of(bound))
            }
            WhereComparison::Contains(property) => tagged("contains", Written::Of(property)),
            WhereComparison::ContainsAll(property) => tagged("containsAll", Written::Of(property)),
        }
    }
}

impl WrittenShape for RequiredCombination {
    fn written(&self) -> Written<'_> {
        match self {
            RequiredCombination::AnyOf(terms) => tagged("anyOf", Written::Of(terms)),
            RequiredCombination::AllOf(terms) => tagged("allOf", Written::Of(terms)),
        }
    }
}

impl WrittenShape for TypeCondition {
    fn written(&self) -> Written<'_> {
        match self {
            TypeCondition::Equal(a, b) => tagged("equal", list(&[a, b])),
            TypeCondition::NotEqual(a, b) => tagged("notEqual", list(&[a, b])),
            TypeCondition::In(subject, texts) => tagged("in", list(&[subject, texts])),
            TypeCondition::NotIn(subject, texts) => tagged("notIn", list(&[subject, texts])),
            TypeCondition::Contains(list_name, value) => {
                tagged("contains", list(&[list_name, value]))
            }
            TypeCondition::Present(setting) => tagged("present", Written::Of(setting)),
            TypeCondition::Absent(setting) => tagged("absent", Written::Of(setting)),
            TypeCondition::Not(condition) => tagged("not", Written::Of(condition)),
            TypeCondition::AnyOf(conditions) => tagged("anyOf", Written::Of(conditions)),
            TypeCondition::AllOf(conditions) => tagged("allOf", Written::Of(conditions)),
            TypeCondition::IfThen(condition, consequence) => {
                tagged("ifThen", list(&[condition, consequence]))
            }
            TypeCondition::IfThenElse(condition, consequence, alternative) => {
                tagged("ifThenElse", list(&[condition, consequence, alternative]))
            }
        }
    }
}

// The enumerations `serde` leaves untagged: a variant is written as its one field, or as the
// list of its fields

impl WrittenShape for CountOf {
    fn written(&self) -> Written<'_> {
        match self {
            CountOf::Every(document_type) => document_type.written(),
            CountOf::Filtered(document_type, filter) => list(&[document_type, filter]),
        }
    }
}

impl WrittenShape for SumOf {
    fn written(&self) -> Written<'_> {
        match self {
            SumOf::Every(document_type, property) => list(&[document_type, property]),
            SumOf::Filtered(document_type, property, filter) => {
                list(&[document_type, property, filter])
            }
        }
    }
}

impl WrittenShape for AggregateBinding {
    fn written(&self) -> Written<'_> {
        match self {
            AggregateBinding::Integer(integer) => integer.written(),
            AggregateBinding::Property(property) => property.written(),
            AggregateBinding::Elements(elements) => elements.written(),
            AggregateBinding::Constant(constant) => constant.written(),
        }
    }
}

impl WrittenShape for Literal {
    fn written(&self) -> Written<'_> {
        match self {
            Literal::Null
            | Literal::Boolean(_)
            | Literal::Unsigned(_)
            | Literal::Signed(_)
            | Literal::Float(_) => Written::Scalar(None),
            Literal::Text(text) => text.written(),
            Literal::List(members) => members.written(),
            Literal::Map(entries) => entries.written(),
        }
    }
}
