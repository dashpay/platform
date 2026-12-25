//! The rule language, of `propertyConstraints` and `deleteConstraints`.
//!
//! The grammar writes each condition and each operation as an object of one key, with the
//! number of operands its key takes. What is checked here is what each operand reads (a
//! property path, maybe of the stored document, a system value, or a property of the
//! document a reference finds), how many operands a list holds, and that none is listed
//! twice. `retractedWhen` and the `when` of an `immutable` entry are rules too, which the
//! schema check reads no further than their one key: nothing here is asked of them.

use super::super::native_schema::{is_path, TIMESTAMP_PROPERTIES};
use super::{integer_within, Checked, Place, MAX_NAME_CHARS};
use crate::data_contract::document_type::definition::v0::nested::Nested;
use crate::data_contract::document_type::definition::v0::rule::{
    AggregateBinding, AggregateFilter, CountOf, Expression, Operation, Rule, RulePath, SumOf,
};
use crate::data_contract::document_type::definition::v0::support::{IntegerOrText, OrderedMap};

/// The prefix of a read of the stored document.
const STORED_DOCUMENT_PREFIX: &str = "$old.";

/// `propertyConstraints` or `deleteConstraints`: rules named by words, at least one.
pub(super) fn named(place: &Place<'_>, rules: &OrderedMap<Rule>) -> Checked {
    for (name, rule) in rules.iter() {
        place.at(name, |place| {
            place.word(name)?;
            condition(place, rule)
        })?;
    }
    place.count(rules.len(), 1, None)
}

/// The key a rule is written under.
fn key_of(rule: &Rule) -> &'static str {
    match rule {
        Rule::Equal(..) => "equal",
        Rule::NotEqual(..) => "notEqual",
        Rule::LessThan(..) => "lessThan",
        Rule::LessThanOrEqual(..) => "lessThanOrEqual",
        Rule::GreaterThan(..) => "greaterThan",
        Rule::GreaterThanOrEqual(..) => "greaterThanOrEqual",
        Rule::In(..) => "in",
        Rule::NotIn(..) => "notIn",
        Rule::StartsWith(..) => "startsWith",
        Rule::EndsWith(..) => "endsWith",
        Rule::Contains(..) => "contains",
        Rule::Present(_) => "present",
        Rule::Absent(_) => "absent",
        Rule::AnyOf(_) => "anyOf",
        Rule::AllOf(_) => "allOf",
        Rule::Not(_) => "not",
        Rule::IfThen(..) => "ifThen",
        Rule::IfThenElse(..) => "ifThenElse",
    }
}

/// One condition.
fn condition(place: &Place<'_>, rule: &Rule) -> Checked {
    let key = key_of(rule);
    place.at(key, |place| match rule {
        Rule::Equal(left, right)
        | Rule::NotEqual(left, right)
        | Rule::LessThan(left, right)
        | Rule::LessThanOrEqual(left, right)
        | Rule::GreaterThan(left, right)
        | Rule::GreaterThanOrEqual(left, right)
        | Rule::StartsWith(left, right)
        | Rule::EndsWith(left, right) => {
            place.at(0, |place| expression(place, left))?;
            place.at(1, |place| expression(place, right))
        }
        Rule::In(value, members) | Rule::NotIn(value, members) => {
            place.at(0, |place| expression(place, value))?;
            place.at(1, |place| {
                let of_one_kind = members
                    .iter()
                    .all(|member| matches!(member, IntegerOrText::Integer(_)))
                    || members
                        .iter()
                        .all(|member| matches!(member, IntegerOrText::Text(_)));
                place.ensure(of_one_kind, || {
                    "the members are all integers or all texts".to_string()
                })?;
                place.count(members.len(), 2, None)?;
                place.distinct_values(members)
            })
        }
        Rule::Contains(path, value) => {
            place.at(0, |place| rule_path(place, path))?;
            place.at(1, |place| expression(place, value))
        }
        Rule::Present(path) | Rule::Absent(path) => rule_path(place, path),
        Rule::AnyOf(rules) | Rule::AllOf(rules) => {
            for (index, inner) in rules.iter().enumerate() {
                place.at(index, |place| {
                    condition(place, inner)?;
                    place.excludes(key_of(inner) == key, key)
                })?;
            }
            place.count(rules.len(), 2, None)?;
            place.distinct_values(rules)
        }
        Rule::Not(inner) => {
            condition(place, inner)?;
            place.ensure(!matches!(inner.0, Rule::Not(_) | Rule::NotIn(..)), || {
                "`not` does not negate a `not` or a `notIn`".to_string()
            })
        }
        Rule::IfThen(condition_rule, consequence) => {
            place.at(0, |place| condition(place, condition_rule))?;
            place.at(1, |place| condition(place, consequence))
        }
        Rule::IfThenElse(condition_rule, consequence, alternative) => {
            place.at(0, |place| condition(place, condition_rule))?;
            place.at(1, |place| condition(place, consequence))?;
            place.at(2, |place| condition(place, alternative))
        }
    })
}

/// A value a rule computes: an integer, a property, or an operation.
fn expression(place: &Place<'_>, expression_value: &Expression) -> Checked {
    match expression_value {
        Expression::Integer(_) => Ok(()),
        Expression::Property(text) => property_read(place, text),
        Expression::Operation(operation_value) => operation(place, operation_value),
    }
}

/// Two or more expressions.
fn expressions(place: &Place<'_>, values: &[Nested<Expression>]) -> Checked {
    for (index, value) in values.iter().enumerate() {
        place.at(index, |place| expression(place, value))?;
    }
    place.count(values.len(), 2, None)
}

fn operation(place: &Place<'_>, operation_value: &Operation) -> Checked {
    match operation_value {
        Operation::Referenced(reference, property) => {
            place.at("referenced", |place| referenced(place, reference, property))
        }
        Operation::IfAbsent(path, _) => place.at("ifAbsent", |place| {
            place.at(0, |place| rule_path(place, path))
        }),
        Operation::Add(values) => place.at("add", |place| expressions(place, values)),
        Operation::Multiply(values) => place.at("multiply", |place| expressions(place, values)),
        Operation::Min(values) => place.at("min", |place| expressions(place, values)),
        Operation::Max(values) => place.at("max", |place| expressions(place, values)),
        Operation::Subtract(left, right)
        | Operation::Divide(left, right)
        | Operation::Modulo(left, right)
        | Operation::Power(left, right) => {
            let key = match operation_value {
                Operation::Subtract(..) => "subtract",
                Operation::Divide(..) => "divide",
                Operation::Modulo(..) => "modulo",
                _ => "power",
            };
            place.at(key, |place| {
                place.at(0, |place| expression(place, left))?;
                place.at(1, |place| expression(place, right))
            })
        }
        Operation::Abs(value) => place.at("abs", |place| expression(place, value)),
        Operation::Length(path) => place.at("length", |place| rule_path(place, path)),
        Operation::ByteLength(path) => place.at("byteLength", |place| rule_path(place, path)),
        Operation::Count(path) => place.at("count", |place| rule_path(place, path)),
        Operation::CountPresent(paths) => place.at("countPresent", |place| {
            for (index, path) in paths.iter().enumerate() {
                place.at(index, |place| rule_path(place, path))?;
            }
            place.count(paths.len(), 2, None)?;
            place.distinct_values(paths)
        }),
        Operation::ByteAt(path, index) => place.at("byteAt", |place| {
            place.at(0, |place| rule_path(place, path))?;
            place.at(1, |place| {
                place.ensure(integer_within(*index, 0, i64::from(u16::MAX)), || {
                    format!("the byte index is not 0 to {}", u16::MAX)
                })
            })
        }),
        Operation::CountOf(operands) => place.at("countOf", |place| match operands {
            CountOf::Every((document_type,)) => counted_type(place, document_type),
            CountOf::Filtered(document_type, filter) => {
                counted_type(place, document_type)?;
                place.at(1, |place| aggregate_filter(place, filter))
            }
        }),
        Operation::SumOf(operands) => place.at("sumOf", |place| {
            let (document_type, property, filter) = match operands {
                SumOf::Every(document_type, property) => (document_type, property, None),
                SumOf::Filtered(document_type, property, filter) => {
                    (document_type, property, Some(filter))
                }
            };
            counted_type(place, document_type)?;
            place.at(1, |place| {
                place.ensure(is_path(property), || {
                    format!("\"{property}\" is not a property path")
                })
            })?;
            match filter {
                Some(filter) => place.at(2, |place| aggregate_filter(place, filter)),
                None => Ok(()),
            }
        }),
        Operation::Const(_) => Ok(()),
    }
}

/// The document type an aggregate counts: a name of 1 to 64 characters.
fn counted_type(place: &Place<'_>, document_type: &str) -> Checked {
    place.at(0, |place| {
        place.text_length(document_type, 1, Some(MAX_NAME_CHARS))
    })
}

/// A property a rule reads, written as a text: a path of the document, maybe of its stored
/// version, `$ownerId`, `$revision`, a system timestamp, or `$actorId` where the rules read it
/// ([`Place::is_rule_actor`]).
#[track_caller]
fn property_read(place: &Place<'_>, text: &str) -> Checked {
    let read = text.strip_prefix(STORED_DOCUMENT_PREFIX).unwrap_or(text);
    place.ensure(
        matches!(read, "$ownerId" | "$revision")
            || TIMESTAMP_PROPERTIES.contains(&read)
            || is_path(read)
            || place.is_rule_actor(text),
        || format!("\"{text}\" is not a property a rule reads"),
    )
}

/// A property a rule reads: of the document, or of the document a reference finds.
fn rule_path(place: &Place<'_>, path: &RulePath) -> Checked {
    match path {
        RulePath::Property(text) => property_read(place, text),
        RulePath::Referenced(read) => place.at("referenced", |place| {
            referenced(place, &read.referenced.0, &read.referenced.1)
        }),
    }
}

/// `[reference, property]`: the reference property, a path, and what is read of the document
/// it finds.
fn referenced(place: &Place<'_>, reference: &str, property: &str) -> Checked {
    place.at(0, |place| {
        place.ensure(is_path(reference), || {
            format!("\"{reference}\" is not a property path")
        })
    })?;
    place.at(1, |place| {
        place.ensure(
            matches!(property, "$id" | "$ownerId" | "$creatorId")
                || TIMESTAMP_PROPERTIES.contains(&property)
                || is_path(property),
            || format!("\"{property}\" is not what a rule reads of a referenced document"),
        )
    })
}

/// The filter of a `countOf` or `sumOf`: at least one property path or `$ownerId`, each
/// bound to a path, `$ownerId`, `$id`, an integer, a constant or the elements of an array.
fn aggregate_filter(place: &Place<'_>, filter: &AggregateFilter) -> Checked {
    place.count(filter.len(), 1, None)?;
    for (name, binding) in filter.iter() {
        place.at(name, |place| {
            place.ensure(name == "$ownerId" || is_path(name), || {
                format!("\"{name}\" is not `$ownerId` or a property path")
            })?;
            match binding {
                AggregateBinding::Integer(_) | AggregateBinding::Constant(_) => Ok(()),
                AggregateBinding::Property(text) => place.ensure(
                    matches!(text.as_str(), "$ownerId" | "$id") || is_path(text),
                    || format!("\"{text}\" is not `$ownerId`, `$id` or a property path"),
                ),
                AggregateBinding::Elements(elements) => place.at("in", |place| {
                    place.ensure(is_path(&elements.array), || {
                        format!("\"{}\" is not a property path", elements.array)
                    })
                }),
            }
        })?;
    }
    Ok(())
}
