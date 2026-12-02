//! The rule language read from a typed definition: the typed twins of the readers of a
//! schema's rules in the parent module, each named after the reader it stands for.
//!
//! A rule of a definition has the shape of the grammar already (a condition is one of the
//! conditions, an operand an integer, a path or one of the operations), so the refusals of
//! shape those readers make cannot arise here. Every other refusal is made as the reader makes
//! it of the schema the definition writes back to, in the same order and with the same place
//! in the rule (`anyOf[1].lessThan[0]`).

use super::*;
use crate::data_contract::document_type::definition::v0::rule::{
    AggregateBinding as DefinedBinding, AggregateFilter as DefinedFilter,
    CountOf as DefinedCountOf, Expression as DefinedExpression, Operation as DefinedOperation,
    Rule as DefinedRule, RulePath as DefinedRulePath, SumOf as DefinedSumOf,
};
use crate::data_contract::document_type::definition::v0::support::{
    Integer as DefinedInteger, IntegerOrText, OrderedMap,
};

/// Reads the rules a definition declares by name under `keyword` (`parse_named_rules`).
pub(in crate::data_contract::document_type) fn named_rules(
    rules: Option<&OrderedMap<DefinedRule>>,
    keyword: &str,
    document_type_name: &str,
    property_kind: &dyn Fn(&str) -> Option<EqualityKind>,
    platform_version: &PlatformVersion,
) -> Result<BTreeMap<String, PropertyConstraint>, DataContractError> {
    let structure_error = |message: String| {
        DataContractError::InvalidContractStructure(format!(
            "document type \"{document_type_name}\" {keyword} {message}"
        ))
    };
    let Some(rules) = rules else {
        return Ok(BTreeMap::new());
    };
    if rules.is_empty() {
        return Err(structure_error(
            "must declare at least one rule".to_string(),
        ));
    }

    let context = ParseContext {
        document_type_name,
        property_kind,
        platform_version,
    };
    let mut constraints = BTreeMap::new();
    for (name, rule) in rules.iter() {
        if !is_rule_name(name) {
            return Err(structure_error(format!(
                "names a rule \"{}\", but a rule name is 1 to 64 letters, digits or underscores",
                Value::Text(name.to_string()).non_qualified_string_representation()
            )));
        }
        let constraint = condition(rule, &mut String::new(), 0, &context)
            .map_err(|message| structure_error(format!("rule \"{name}\" {message}")))?;
        if constraints.insert(name.to_string(), constraint).is_some() {
            return Err(structure_error(format!("declares rule \"{name}\" twice")));
        }
    }
    Ok(constraints)
}

/// Reads one condition of a definition (`parse_property_constraint_condition`).
pub(in crate::data_contract::document_type) fn constraint_condition(
    rule: &DefinedRule,
    document_type_name: &str,
    property_kind: &dyn Fn(&str) -> Option<EqualityKind>,
    platform_version: &PlatformVersion,
) -> Result<PropertyConstraint, String> {
    let context = ParseContext {
        document_type_name,
        property_kind,
        platform_version,
    };
    condition(rule, &mut String::new(), 0, &context)
}

/// An integer of a definition as the value a schema holds for it.
fn written_integer(integer: &DefinedInteger) -> Value {
    match integer {
        DefinedInteger::Unsigned(integer) => Value::U64(*integer),
        DefinedInteger::Signed(integer) => Value::I64(integer.get()),
        DefinedInteger::Whole(number) => Value::Float(number.get()),
    }
}

/// The path a `referenced` operand at `at` is read through (`referenced_operand`).
fn referenced(reference: &str, field: &str, at: &str) -> Result<String, String> {
    let at = if at.is_empty() {
        REFERENCED.to_string()
    } else {
        format!("{at}.{REFERENCED}")
    };
    if reference.is_empty() || !reference.split('.').all(is_rule_name) {
        return Err(format!(
            "at {at}[0] names \"{reference}\", but a reference property is the dotted path \
             of a property of the type, each name of 1 to 64 letters, digits or underscores"
        ));
    }
    let is_field = is_referenced_system_agreement_property(field)
        || SystemProperty::from_name(field).is_some()
        || (!field.is_empty() && field.split('.').all(is_rule_name));
    if !is_field {
        return Err(format!(
            "at {at}[1] names \"{field}\", but a field of the referenced document is a \
             property path of its type, its $id, $ownerId or $creatorId, or a time or height \
             it records"
        ));
    }
    Ok(referenced_path(reference, field))
}

/// The path an operand names where a property path stands (`named_path`): `None` for an
/// operand that is neither a bare path nor a `referenced` one.
fn named_path(operand: &DefinedExpression, at: &str) -> Option<Result<String, String>> {
    match operand {
        DefinedExpression::Property(path) => Some(bare_path(path, at)),
        DefinedExpression::Operation(DefinedOperation::Referenced(reference, field)) => {
            Some(referenced(reference, field, at))
        }
        _ => None,
    }
}

/// The path a keyword that takes a path names (`named_path` of what a schema holds there).
fn rule_path(path: &DefinedRulePath, at: &str) -> Result<String, String> {
    match path {
        DefinedRulePath::Property(path) => bare_path(path, at),
        DefinedRulePath::Referenced(read) => referenced(&read.referenced.0, &read.referenced.1, at),
    }
}

fn is_const(operand: &DefinedExpression) -> bool {
    matches!(
        operand,
        DefinedExpression::Operation(DefinedOperation::Const(_))
    )
}

fn is_text_if_absent(operand: &DefinedExpression) -> bool {
    matches!(
        operand,
        DefinedExpression::Operation(DefinedOperation::IfAbsent(_, IntegerOrText::Text(_)))
    )
}

/// The kinds the two sides of a comparison compare as (`side_kinds`).
fn side_kinds(
    context: &ParseContext,
    left: &DefinedExpression,
    right: &DefinedExpression,
) -> (Option<EqualityKind>, Option<EqualityKind>) {
    let path = |operand: &DefinedExpression| named_path(operand, "").and_then(Result::ok);
    let (left_path, right_path) = (path(left), path(right));
    let kind = |path: &Option<String>| path.as_deref().and_then(|path| path_kind(context, path));
    let open = |path: &Option<String>| path.as_deref().is_some_and(has_open_kind);
    let (left_kind, right_kind) = (kind(&left_path), kind(&right_path));
    (
        left_kind.or(if open(&left_path) { right_kind } else { None }),
        right_kind.or(if open(&right_path) { left_kind } else { None }),
    )
}

/// The key a schema writes a condition under.
fn condition_key(rule: &DefinedRule) -> &'static str {
    match rule {
        DefinedRule::Equal(..) => ConstraintComparison::Equal.wire_name(),
        DefinedRule::NotEqual(..) => ConstraintComparison::NotEqual.wire_name(),
        DefinedRule::LessThan(..) => ConstraintComparison::LessThan.wire_name(),
        DefinedRule::LessThanOrEqual(..) => ConstraintComparison::LessThanOrEqual.wire_name(),
        DefinedRule::GreaterThan(..) => ConstraintComparison::GreaterThan.wire_name(),
        DefinedRule::GreaterThanOrEqual(..) => ConstraintComparison::GreaterThanOrEqual.wire_name(),
        DefinedRule::In(..) => IN,
        DefinedRule::NotIn(..) => NOT_IN,
        DefinedRule::StartsWith(..) => STARTS_WITH,
        DefinedRule::EndsWith(..) => ENDS_WITH,
        DefinedRule::Contains(..) => CONTAINS,
        DefinedRule::Present(_) => PRESENT,
        DefinedRule::Absent(_) => ABSENT,
        DefinedRule::AnyOf(_) => ANY_OF,
        DefinedRule::AllOf(_) => ALL_OF,
        DefinedRule::Not(_) => NOT,
        DefinedRule::IfThen(..) => IF_THEN,
        DefinedRule::IfThenElse(..) => IF_THEN_ELSE,
    }
}

/// A condition at `at`, `depth` levels into its rule (`parse_condition`).
///
/// Only the conditions that hold conditions are read here, so that a rule nested to the
/// depth the language allows takes no more of the stack than these few lines need at each
/// level: every other condition is read by [`leaf_condition`].
fn condition(
    rule: &DefinedRule,
    at: &mut String,
    depth: usize,
    context: &ParseContext,
) -> Result<PropertyConstraint, String> {
    if depth > MAX_PROPERTY_CONSTRAINT_PARSE_DEPTH {
        return Err(too_deep(at));
    }
    let key = condition_key(rule);
    let parent = enter(at, key);
    let condition = match rule {
        DefinedRule::AnyOf(conditions) => {
            PropertyConstraint::AnyOf(condition_list(conditions, key, at, depth + 1, context)?)
        }
        DefinedRule::AllOf(conditions) => {
            PropertyConstraint::AllOf(condition_list(conditions, key, at, depth + 1, context)?)
        }
        DefinedRule::Not(negated) => {
            if let Some(refusal) = negation_refusal(&negated.0, at) {
                return Err(refusal);
            }
            PropertyConstraint::Not(Box::new(condition(&negated.0, at, depth + 1, context)?))
        }
        DefinedRule::IfThen(condition, then) => PropertyConstraint::IfThen {
            condition: part(0, &condition.0, at, depth, context)?,
            then: part(1, &then.0, at, depth, context)?,
            otherwise: None,
        },
        DefinedRule::IfThenElse(condition, then, otherwise) => PropertyConstraint::IfThen {
            condition: part(0, &condition.0, at, depth, context)?,
            then: part(1, &then.0, at, depth, context)?,
            otherwise: Some(part(2, &otherwise.0, at, depth, context)?),
        },
        _ => leaf_condition(rule, key, parent, at, depth, context)?,
    };
    at.truncate(parent);
    Ok(condition)
}

/// The refusal of a condition nested deeper than the language allows.
#[inline(never)]
fn too_deep(at: &str) -> String {
    format!(
        "{}nests deeper than {MAX_PROPERTY_CONSTRAINT_PARSE_DEPTH} levels",
        located(at)
    )
}

/// The refusal of a `not` that holds a `not` or a `notIn`, each of which says what another
/// condition says.
#[inline(never)]
fn negation_refusal(negated: &DefinedRule, at: &str) -> Option<String> {
    match negated {
        DefinedRule::Not(_) => Some(format!(
            "at {at}.{NOT} is a not directly inside a not, which says what the \
             condition inside it says: declare that condition"
        )),
        DefinedRule::NotIn(..) => Some(format!(
            "at {at}.{NOT_IN} is a notIn directly inside a not, which says what an in \
             of the same values says: declare that in"
        )),
        _ => None,
    }
}

/// Part `index` of an `ifThen` or an `ifThenElse`.
#[inline(never)]
fn part(
    index: usize,
    rule: &DefinedRule,
    at: &mut String,
    depth: usize,
    context: &ParseContext,
) -> Result<Box<PropertyConstraint>, String> {
    let base = at.len();
    // Writing to a `String` cannot fail
    let _ = write!(at, "[{index}]");
    let parsed = condition(rule, at, depth + 1, context);
    at.truncate(base);
    parsed.map(Box::new)
}

/// A condition that holds no condition, whose key the caller has entered `at` for: `parent`
/// is the length of `at` before it.
#[inline(never)]
fn leaf_condition(
    rule: &DefinedRule,
    key: &str,
    parent: usize,
    at: &mut String,
    depth: usize,
    context: &ParseContext,
) -> Result<PropertyConstraint, String> {
    let kind_of = |path: &str| path_kind(context, path);
    let comparison_of = |comparison: ConstraintComparison,
                         left: &DefinedExpression,
                         right: &DefinedExpression,
                         at: &mut String|
     -> Result<Result<PropertyConstraint, PropertyConstraint>, String> {
        let (left_kind, right_kind) = side_kinds(context, left, right);
        let open = |side: &DefinedExpression| {
            named_path(side, "")
                .and_then(Result::ok)
                .is_some_and(|path| has_open_kind(&path))
        };
        let open_pair = matches!(
            comparison,
            ConstraintComparison::Equal | ConstraintComparison::NotEqual
        ) && open(left)
            && open(right);
        if is_const(left)
            || is_const(right)
            || is_text_if_absent(left)
            || is_text_if_absent(right)
            || (left_kind.is_some() && right_kind.is_some())
            || open_pair
        {
            let compare = match (left_kind, right_kind) {
                (Some(EqualityKind::Bytes), _) | (_, Some(EqualityKind::Bytes)) => {
                    return Err(format!(
                        "at {at} compares a byte array property, which only startsWith \
                         and endsWith test, against a {{ \"const\": hex }} or another \
                         byte array property: byteAt reads one of its bytes"
                    ));
                }
                (Some(left_kind), Some(right_kind)) if left_kind != right_kind => {
                    return Err(format!(
                        "at {at} compares a string property with an identifier \
                         property"
                    ));
                }
                (Some(EqualityKind::Identifier), _) | (_, Some(EqualityKind::Identifier)) => {
                    identifier_comparison(comparison, left, right, at)?
                }
                _ => text_comparison(comparison, left, right, at)?,
            };
            at.truncate(parent);
            // Returned at once, as the reader returns it
            return compare.map(Err).ok_or_else(|| {
                format!(
                    "{}reads no property, so it would hold for every document or for \
                     none",
                    located(at)
                )
            });
        }
        let (left, right) = operand_pair(left, right, at, depth + 1, context)?;
        if !left.reads_property() && !right.reads_property() {
            at.truncate(parent);
            return Err(format!(
                "{}reads no property, so it would hold for every document or for none",
                located(at)
            ));
        }
        Ok(Ok(PropertyConstraint::Compare {
            comparison,
            left,
            right,
        }))
    };
    Ok(match rule {
        DefinedRule::In(operand, values) | DefinedRule::NotIn(operand, values) => {
            let base = at.len();
            let over_strings = matches!(values.first(), Some(IntegerOrText::Text(_)));
            let identifier_path = match named_path(operand, &format!("{at}[0]")) {
                Some(Err(error)) => return Err(error),
                Some(Ok(path))
                    if over_strings && kind_of(&path) == Some(EqualityKind::Identifier) =>
                {
                    Some(path)
                }
                _ => None,
            };
            let listed = if let Some(path) = identifier_path {
                at.push_str("[1]");
                let values = in_identifier_values(values, at)?;
                at.truncate(base);
                PropertyConstraint::IdentifierIn { path, values }
            } else if over_strings {
                let Ok(TextSide::Property(property)) = text_side(operand, &format!("{at}[0]"))
                else {
                    return Err(format!(
                        "at {at}[0] must be the path of a string property or an ifAbsent giving \
                         one a string default: {} over strings reads a string property",
                        if key == NOT_IN { "a notIn" } else { "an in" }
                    ));
                };
                at.push_str("[1]");
                let values = in_text_values(values, at)?;
                at.truncate(base);
                PropertyConstraint::TextIn { property, values }
            } else {
                at.push_str("[0]");
                let operand = expression(operand, at, depth + 1, context)?;
                at.truncate(base);
                if !operand.reads_property() {
                    at.truncate(parent);
                    return Err(format!(
                        "{}reads no property, so it would hold for every document or for none",
                        located(at)
                    ));
                }
                at.push_str("[1]");
                let values = in_values(values, at)?;
                at.truncate(base);
                PropertyConstraint::In { operand, values }
            };
            if key == NOT_IN {
                PropertyConstraint::NotIn(Box::new(listed))
            } else {
                listed
            }
        }
        DefinedRule::StartsWith(text, affix) | DefinedRule::EndsWith(text, affix) => {
            let position = if key == STARTS_WITH {
                AffixPosition::Start
            } else {
                AffixPosition::End
            };
            match side_kinds(context, text, affix) {
                (Some(EqualityKind::Bytes), None | Some(EqualityKind::Bytes))
                | (None, Some(EqualityKind::Bytes)) => {
                    let bytes = bytes_operand(text, &format!("{at}[0]"))?;
                    let affix = bytes_operand(affix, &format!("{at}[1]"))?;
                    if let (BytesOperand::Property(bytes), BytesOperand::Property(affix)) =
                        (&bytes, &affix)
                    {
                        if bytes == affix {
                            return Err(format!(
                                "at {at} tests \"{bytes}\" against itself, so it would hold for \
                                 every document or for none"
                            ));
                        }
                    }
                    at.truncate(parent);
                    return Ok(PropertyConstraint::BytesAffix {
                        position,
                        bytes,
                        affix,
                    });
                }
                (Some(EqualityKind::Bytes), Some(_)) | (Some(_), Some(EqualityKind::Bytes)) => {
                    return Err(format!(
                        "at {at} tests a byte array property against a property that is not \
                         one: a byte array starts or ends with a byte array"
                    ));
                }
                _ => {}
            }
            let text = text_operand(text, &format!("{at}[0]"))?;
            let affix = text_operand(affix, &format!("{at}[1]"))?;
            match (&text, &affix) {
                (TextOperand::Constant(_), TextOperand::Constant(_)) => {
                    at.truncate(parent);
                    return Err(format!(
                        "{}reads no property, so it would hold for every document or for none",
                        located(at)
                    ));
                }
                (TextOperand::Property(text), TextOperand::Property(affix))
                    if text.path == affix.path =>
                {
                    return Err(format!(
                        "at {at} tests \"{}\" against itself, so it would hold for every \
                         document or for none",
                        text.path
                    ));
                }
                _ => {}
            }
            PropertyConstraint::TextAffix {
                position,
                text,
                affix,
            }
        }
        DefinedRule::Contains(array, needle) => {
            let array = match rule_path(array, &format!("{at}[0]")) {
                Err(error) => return Err(error),
                Ok(path)
                    if !either_version_path(&path).starts_with('$')
                        || path.starts_with(REFERENCED_DOCUMENT_PREFIX) =>
                {
                    path
                }
                _ => return Err(format!("at {at}[0] must name an array property path")),
            };
            let base = at.len();
            at.push_str("[1]");
            let array_kind = context.kind_of(&array).or_else(|| {
                if !has_open_kind(&array) {
                    return None;
                }
                if is_const(needle) || is_text_if_absent(needle) {
                    return Some(EqualityKind::Text);
                }
                named_path(needle, "")
                    .and_then(Result::ok)
                    .and_then(|path| path_kind(context, &path))
            });
            let needle = match array_kind {
                Some(EqualityKind::Text) => match text_side(needle, at)? {
                    TextSide::Constant(value) => ContainsNeedle::TextConstant(value),
                    TextSide::Property(property) => ContainsNeedle::TextProperty(property),
                },
                Some(EqualityKind::Identifier) => match identifier_side(needle, at)? {
                    IdentifierSide::Constant(value) => ContainsNeedle::IdentifierConstant(value),
                    IdentifierSide::Property(path) => ContainsNeedle::IdentifierProperty(path),
                },
                Some(EqualityKind::Bytes) | None if is_const(needle) => {
                    return Err(format!(
                        "at {at} is a const, but {array} holds no strings or identifiers: an \
                         integer is written as itself"
                    ));
                }
                Some(EqualityKind::Bytes) | None => {
                    ContainsNeedle::Integer(expression(needle, at, depth + 1, context)?)
                }
            };
            at.truncate(base);
            PropertyConstraint::Contains { array, needle }
        }
        DefinedRule::Present(path) => PropertyConstraint::Present(rule_path(path, at)?),
        DefinedRule::Absent(path) => PropertyConstraint::Absent(rule_path(path, at)?),
        DefinedRule::Equal(left, right) => {
            match comparison_of(ConstraintComparison::Equal, left, right, at)? {
                Ok(compared) => compared,
                Err(returned) => return Ok(returned),
            }
        }
        DefinedRule::NotEqual(left, right) => {
            match comparison_of(ConstraintComparison::NotEqual, left, right, at)? {
                Ok(compared) => compared,
                Err(returned) => return Ok(returned),
            }
        }
        DefinedRule::LessThan(left, right) => {
            match comparison_of(ConstraintComparison::LessThan, left, right, at)? {
                Ok(compared) => compared,
                Err(returned) => return Ok(returned),
            }
        }
        DefinedRule::LessThanOrEqual(left, right) => {
            match comparison_of(ConstraintComparison::LessThanOrEqual, left, right, at)? {
                Ok(compared) => compared,
                Err(returned) => return Ok(returned),
            }
        }
        DefinedRule::GreaterThan(left, right) => {
            match comparison_of(ConstraintComparison::GreaterThan, left, right, at)? {
                Ok(compared) => compared,
                Err(returned) => return Ok(returned),
            }
        }
        DefinedRule::GreaterThanOrEqual(left, right) => {
            match comparison_of(ConstraintComparison::GreaterThanOrEqual, left, right, at)? {
                Ok(compared) => compared,
                Err(returned) => return Ok(returned),
            }
        }
        // The conditions that hold conditions are the caller's
        DefinedRule::AnyOf(_)
        | DefinedRule::AllOf(_)
        | DefinedRule::Not(_)
        | DefinedRule::IfThen(..)
        | DefinedRule::IfThenElse(..) => {
            return Err(format!("at {at} holds conditions"));
        }
    })
}

/// The conditions an `anyOf` or `allOf` lists (`condition_list`).
fn condition_list(
    conditions: &[impl std::ops::Deref<Target = DefinedRule>],
    key: &str,
    at: &mut String,
    depth: usize,
    context: &ParseContext,
) -> Result<Vec<PropertyConstraint>, String> {
    if conditions.len() < 2 {
        return Err(format!("at {at} must list two or more conditions"));
    }
    let base = at.len();
    let mut parsed = Vec::with_capacity(conditions.len());
    for (index, listed) in conditions.iter().enumerate() {
        let listed: &DefinedRule = listed;
        // Writing to a `String` cannot fail
        let _ = write!(at, "[{index}]");
        if condition_key(listed) == key {
            return Err(format!(
                "at {at} is an {key} directly inside an {key}, which says what one flat list \
                 says: list its conditions in the outer {key}"
            ));
        }
        parsed.push(condition(listed, at, depth, context)?);
        at.truncate(base);
    }
    Ok(parsed)
}

/// The values an `in` lists (`in_values`).
fn in_values(values: &[IntegerOrText], at: &mut String) -> Result<BTreeSet<i128>, String> {
    if values.len() < 2 {
        return Err(format!("at {at} must list two or more integer values"));
    }
    let base = at.len();
    let mut seen = BTreeMap::new();
    for (index, value) in values.iter().enumerate() {
        // Writing to a `String` cannot fail
        let _ = write!(at, "[{index}]");
        let IntegerOrText::Integer(integer) = value else {
            return Err(format!("at {at} must be an integer value"));
        };
        let integer = integer_value(&written_integer(integer), at)?;
        if let Some(earlier) = seen.insert(integer, index) {
            return Err(format!(
                "at {at} repeats the value at {}[{earlier}]",
                &at[..base]
            ));
        }
        at.truncate(base);
    }
    Ok(seen.into_keys().collect())
}

/// The values an `in` over strings lists (`in_text_values`).
fn in_text_values(values: &[IntegerOrText], at: &mut String) -> Result<BTreeSet<String>, String> {
    if values.len() < 2 {
        return Err(format!("at {at} must list two or more string values"));
    }
    let base = at.len();
    let mut seen = BTreeMap::new();
    for (index, value) in values.iter().enumerate() {
        // Writing to a `String` cannot fail
        let _ = write!(at, "[{index}]");
        let IntegerOrText::Text(text) = value else {
            return Err(format!("at {at} must be a string, as the first value is"));
        };
        if let Some(earlier) = seen.insert(text.as_str(), index) {
            return Err(format!(
                "at {at} repeats the value at {}[{earlier}]",
                &at[..base]
            ));
        }
        at.truncate(base);
    }
    Ok(seen.into_keys().map(str::to_string).collect())
}

/// The values an `in` over identifiers lists (`in_identifier_values`).
fn in_identifier_values(
    values: &[IntegerOrText],
    at: &mut String,
) -> Result<BTreeSet<Identifier>, String> {
    if values.len() < 2 {
        return Err(format!("at {at} must list two or more identifiers"));
    }
    let base = at.len();
    let mut seen = BTreeMap::new();
    for (index, value) in values.iter().enumerate() {
        // Writing to a `String` cannot fail
        let _ = write!(at, "[{index}]");
        let IntegerOrText::Text(text) = value else {
            return Err(format!("at {at} must be an identifier, written base58"));
        };
        let identifier = identifier_text(text, at)?;
        if let Some(earlier) = seen.insert(identifier, index) {
            return Err(format!(
                "at {at} repeats the value at {}[{earlier}]",
                &at[..base]
            ));
        }
        at.truncate(base);
    }
    Ok(seen.into_keys().collect())
}

/// The identifier a base58 string at `at` spells (`identifier_constant`).
fn identifier_text(text: &str, at: &str) -> Result<Identifier, String> {
    Identifier::from_base58_text(text).ok_or_else(|| {
        format!("at {at} holds \"{text}\", which is not a base58 identifier of 32 bytes")
    })
}

/// A side of a comparison of identifiers (`identifier_side`).
fn identifier_side(operand: &DefinedExpression, at: &str) -> Result<IdentifierSide, String> {
    if let DefinedExpression::Operation(DefinedOperation::Const(constant)) = operand {
        return identifier_text(constant, &format!("{at}.{CONST}")).map(IdentifierSide::Constant);
    }
    if let Some(path) = named_path(operand, at) {
        return path.map(IdentifierSide::Property);
    }
    if is_text_if_absent(operand) {
        return Err(format!(
            "at {at} gives an identifier property a default, which identifiers do not take"
        ));
    }
    Err(format!(
        "at {at} must be the path of an identifier property or a const: identifiers are \
         compared with identifiers"
    ))
}

/// A comparison of identifiers (`identifier_comparison`).
fn identifier_comparison(
    comparison: ConstraintComparison,
    left: &DefinedExpression,
    right: &DefinedExpression,
    at: &str,
) -> Result<Option<PropertyConstraint>, String> {
    if !matches!(
        comparison,
        ConstraintComparison::Equal | ConstraintComparison::NotEqual
    ) {
        return Err(format!(
            "at {at} compares identifiers, which only equal and notEqual do"
        ));
    }
    let left = identifier_side(left, &format!("{at}[0]"))?;
    let right = identifier_side(right, &format!("{at}[1]"))?;
    Ok(match (left, right) {
        (IdentifierSide::Constant(_), IdentifierSide::Constant(_)) => None,
        (IdentifierSide::Property(path), IdentifierSide::Constant(value))
        | (IdentifierSide::Constant(value), IdentifierSide::Property(path)) => {
            Some(PropertyConstraint::IdentifierCompare {
                comparison,
                path,
                value,
            })
        }
        (IdentifierSide::Property(left), IdentifierSide::Property(right)) if left == right => {
            return Err(format!(
                "at {at} compares \"{left}\" with itself, so it would hold for every document or \
                 for none"
            ));
        }
        (IdentifierSide::Property(left), IdentifierSide::Property(right)) => {
            Some(PropertyConstraint::IdentifierCompareProperties {
                comparison,
                left,
                right,
            })
        }
    })
}

/// A side of a comparison of strings (`text_side`).
fn text_side(operand: &DefinedExpression, at: &str) -> Result<TextSide, String> {
    if let DefinedExpression::Operation(DefinedOperation::Const(constant)) = operand {
        return Ok(TextSide::Constant(constant.clone()));
    }
    if let Some(path) = named_path(operand, at) {
        return Ok(TextSide::Property(TextProperty {
            path: path?,
            if_absent: None,
        }));
    }
    if let DefinedExpression::Operation(DefinedOperation::IfAbsent(
        path,
        IntegerOrText::Text(default),
    )) = operand
    {
        return Ok(TextSide::Property(TextProperty {
            path: rule_path(path, &format!("{at}.{IF_ABSENT}[0]"))?,
            if_absent: Some(default.clone()),
        }));
    }
    Err(format!(
        "at {at} must be the path of a string property, an ifAbsent giving one a string \
         default, or a const: strings are compared with strings"
    ))
}

/// A side of a `startsWith` or `endsWith` (`text_operand`).
fn text_operand(operand: &DefinedExpression, at: &str) -> Result<TextOperand, String> {
    Ok(match text_side(operand, at)? {
        TextSide::Constant(value) => TextOperand::Constant(value),
        TextSide::Property(property) => TextOperand::Property(property),
    })
}

/// A side of a `startsWith` or `endsWith` of byte arrays (`bytes_operand`).
fn bytes_operand(operand: &DefinedExpression, at: &str) -> Result<BytesOperand, String> {
    if let DefinedExpression::Operation(DefinedOperation::Const(hex)) = operand {
        return hex::decode(hex).map(BytesOperand::Constant).map_err(|_| {
            format!(
                "at {at}.{CONST} holds \"{hex}\", which is not an even number of hex digits: \
                 a byte array constant is written in hex, two digits a byte"
            )
        });
    }
    if let Some(path) = named_path(operand, at) {
        return path.map(BytesOperand::Property);
    }
    if matches!(
        operand,
        DefinedExpression::Operation(DefinedOperation::IfAbsent(..))
    ) {
        return Err(format!(
            "at {at} gives a byte array property a default, which byte arrays do not take"
        ));
    }
    Err(format!(
        "at {at} must be the path of a byte array property or a {{ \"const\": hex }}: a byte \
         array starts or ends with a byte array"
    ))
}

/// A comparison of strings (`text_comparison`).
fn text_comparison(
    comparison: ConstraintComparison,
    left: &DefinedExpression,
    right: &DefinedExpression,
    at: &str,
) -> Result<Option<PropertyConstraint>, String> {
    if !matches!(
        comparison,
        ConstraintComparison::Equal | ConstraintComparison::NotEqual
    ) {
        return Err(format!(
            "at {at} compares strings, which only equal and notEqual do"
        ));
    }
    let left = text_side(left, &format!("{at}[0]"))?;
    let right = text_side(right, &format!("{at}[1]"))?;
    Ok(match (left, right) {
        (TextSide::Constant(_), TextSide::Constant(_)) => None,
        (TextSide::Property(property), TextSide::Constant(value))
        | (TextSide::Constant(value), TextSide::Property(property)) => {
            Some(PropertyConstraint::TextCompare {
                comparison,
                property,
                value,
            })
        }
        (TextSide::Property(left), TextSide::Property(right)) if left == right => {
            return Err(format!(
                "at {at} compares \"{}\" with itself, so it would hold for every document or for \
                 none",
                left.path
            ));
        }
        (TextSide::Property(left), TextSide::Property(right)) => {
            Some(PropertyConstraint::TextCompareProperties {
                comparison,
                left,
                right,
            })
        }
    })
}

/// The key a schema writes an operation under.
fn operation_key(operation: &DefinedOperation) -> &'static str {
    match operation {
        DefinedOperation::Referenced(..) => REFERENCED,
        DefinedOperation::IfAbsent(..) => IF_ABSENT,
        DefinedOperation::Add(_) => ADD,
        DefinedOperation::Multiply(_) => MULTIPLY,
        DefinedOperation::Subtract(..) => SUBTRACT,
        DefinedOperation::Divide(..) => DIVIDE,
        DefinedOperation::Modulo(..) => MODULO,
        DefinedOperation::Power(..) => POWER,
        DefinedOperation::Min(_) => MIN,
        DefinedOperation::Max(_) => MAX,
        DefinedOperation::Abs(_) => ABS,
        DefinedOperation::Length(_) => LENGTH,
        DefinedOperation::ByteLength(_) => BYTE_LENGTH,
        DefinedOperation::Count(_) => COUNT,
        DefinedOperation::CountPresent(_) => COUNT_PRESENT,
        DefinedOperation::ByteAt(..) => BYTE_AT,
        DefinedOperation::CountOf(_) => COUNT_OF,
        DefinedOperation::SumOf(_) => SUM_OF,
        DefinedOperation::Const(_) => CONST,
    }
}

/// An operand at `at`, `depth` levels into its rule (`parse_expression`).
///
/// Only the operations that hold operands are read here, as only the conditions that hold
/// conditions are read by [`condition`]: every other operation is read by [`leaf_operation`].
fn expression(
    operand: &DefinedExpression,
    at: &mut String,
    depth: usize,
    context: &ParseContext,
) -> Result<ConstraintExpression, String> {
    if depth > MAX_PROPERTY_CONSTRAINT_PARSE_DEPTH {
        return Err(operand_too_deep(at));
    }
    let operation = match operand {
        DefinedExpression::Property(path) => return bare_operand(path, at),
        DefinedExpression::Integer(integer) => {
            return integer_value(&written_integer(integer), at).map(ConstraintExpression::Value);
        }
        DefinedExpression::Operation(operation) => operation,
    };
    let key = operation_key(operation);
    let parent = at.len();
    at.push('.');
    at.push_str(key);
    let expression = match operation {
        DefinedOperation::Add(operands) => {
            ConstraintExpression::Add(operand_list(operands, at, depth + 1, context)?)
        }
        DefinedOperation::Min(operands) => {
            ConstraintExpression::Min(operand_list(operands, at, depth + 1, context)?)
        }
        DefinedOperation::Max(operands) => {
            ConstraintExpression::Max(operand_list(operands, at, depth + 1, context)?)
        }
        DefinedOperation::Abs(operand) => {
            ConstraintExpression::Abs(Box::new(expression(&operand.0, at, depth + 1, context)?))
        }
        DefinedOperation::Multiply(operands) => {
            ConstraintExpression::Multiply(operand_list(operands, at, depth + 1, context)?)
        }
        DefinedOperation::Subtract(left, right) => {
            let (left, right) = operand_pair(&left.0, &right.0, at, depth + 1, context)?;
            ConstraintExpression::Subtract(Box::new(left), Box::new(right))
        }
        DefinedOperation::Divide(dividend, divisor)
        | DefinedOperation::Modulo(dividend, divisor) => {
            let (dividend, divisor) =
                operand_pair(&dividend.0, &divisor.0, at, depth + 1, context)?;
            if divisor == ConstraintExpression::Value(0) {
                return Err(format!("at {at} divides by 0"));
            }
            if key == DIVIDE {
                ConstraintExpression::Divide(Box::new(dividend), Box::new(divisor))
            } else {
                ConstraintExpression::Modulo(Box::new(dividend), Box::new(divisor))
            }
        }
        DefinedOperation::Power(base, exponent) => {
            let (base, exponent) = operand_pair(&base.0, &exponent.0, at, depth + 1, context)?;
            if let ConstraintExpression::Value(exponent) = exponent {
                if exponent < 0 {
                    return Err(format!(
                        "at {at} raises to the negative power {exponent}, which has no \
                         integer result"
                    ));
                }
            }
            ConstraintExpression::Power(Box::new(base), Box::new(exponent))
        }
        _ => leaf_operation(operation, parent, at, context)?,
    };
    at.truncate(parent);
    Ok(expression)
}

/// The refusal of an operand nested deeper than the language allows.
#[inline(never)]
fn operand_too_deep(at: &str) -> String {
    format!("at {at} nests deeper than {MAX_PROPERTY_CONSTRAINT_PARSE_DEPTH} levels")
}

/// An operand written as a bare path: a system value a rule reads, or a property.
#[inline(never)]
fn bare_operand(path: &str, at: &str) -> Result<ConstraintExpression, String> {
    let path = bare_path(path, at)?;
    if let Some(read) = SystemRead::from_name(&path) {
        return Ok(ConstraintExpression::System(read));
    }
    Ok(ConstraintExpression::Property { path, if_absent: 0 })
}

/// An operation that holds no operand, whose key the caller has entered `at` for: `parent`
/// is the length of `at` before it.
#[inline(never)]
fn leaf_operation(
    operation: &DefinedOperation,
    parent: usize,
    at: &mut String,
    context: &ParseContext,
) -> Result<ConstraintExpression, String> {
    Ok(match operation {
        DefinedOperation::IfAbsent(path, if_absent) => {
            let path = rule_path(path, &format!("{at}[0]"))?;
            match SystemRead::from_name(&path) {
                Some(SystemRead { stored: false, .. }) => {
                    return Err(format!(
                        "at {at} gives {path} a default, but a system property a rule reads is \
                         always set: name it on its own"
                    ));
                }
                Some(SystemRead { stored: true, .. }) => {
                    return Err(format!(
                        "at {at} gives {path} a default, but a system value of the stored \
                         version is always set, and reads 0 on a create, which has none: name \
                         it on its own"
                    ));
                }
                None => {}
            }
            let IntegerOrText::Integer(if_absent) = if_absent else {
                return Err(format!(
                    "at {at} gives a string default, which only a comparison of strings \
                     takes, never an integer expression"
                ));
            };
            at.push_str("[1]");
            ConstraintExpression::Property {
                path,
                if_absent: integer_value(&written_integer(if_absent), at)?,
            }
        }
        DefinedOperation::Length(path)
        | DefinedOperation::ByteLength(path)
        | DefinedOperation::Count(path) => {
            let path = rule_path(path, at)?;
            let measure = match operation {
                DefinedOperation::Length(_) => SizeMeasure::Length,
                DefinedOperation::ByteLength(_) => SizeMeasure::ByteLength,
                _ => SizeMeasure::Count,
            };
            ConstraintExpression::Size { measure, path }
        }
        DefinedOperation::CountPresent(paths) => {
            ConstraintExpression::CountPresent(count_present_paths(paths, at)?)
        }
        DefinedOperation::ByteAt(path, index) => {
            let path = rule_path(path, &format!("{at}[0]"))?;
            if is_owner_path(&path) || SystemRead::from_name(&path).is_some() {
                return Err(format!(
                    "at {at} names {path}, but byteAt reads a byte array property"
                ));
            }
            at.push_str("[1]");
            let index = integer_value(&written_integer(index), at)?;
            let Ok(index) = u16::try_from(index) else {
                return Err(format!(
                    "at {at} holds {index}, but the index of a byte is an integer from 0 to {}, \
                     as a byte array's maxItems is",
                    u16::MAX
                ));
            };
            ConstraintExpression::ByteAt { path, index }
        }
        DefinedOperation::CountOf(count_of) => {
            let (document_type, filter) = match count_of {
                DefinedCountOf::Every((document_type,)) => (document_type, None),
                DefinedCountOf::Filtered(document_type, filter) => (document_type, Some(filter)),
            };
            ConstraintExpression::Aggregate(aggregate(document_type, None, filter, at, context)?)
        }
        DefinedOperation::SumOf(sum_of) => {
            let (document_type, property, filter) = match sum_of {
                DefinedSumOf::Every(document_type, property) => (document_type, property, None),
                DefinedSumOf::Filtered(document_type, property, filter) => {
                    (document_type, property, Some(filter))
                }
            };
            ConstraintExpression::Aggregate(aggregate(
                document_type,
                Some(property),
                filter,
                at,
                context,
            )?)
        }
        DefinedOperation::Referenced(reference, field) => {
            at.truncate(parent);
            ConstraintExpression::Property {
                path: referenced(reference, field, at)?,
                if_absent: 0,
            }
        }
        DefinedOperation::Const(_) => {
            at.truncate(parent);
            return Err(format!(
                "at {at} is a string constant, which only equal and notEqual compare, with a \
                 string property, never inside an integer expression"
            ));
        }
        // The operations that hold operands are the caller's
        DefinedOperation::Add(_)
        | DefinedOperation::Min(_)
        | DefinedOperation::Max(_)
        | DefinedOperation::Abs(_)
        | DefinedOperation::Multiply(_)
        | DefinedOperation::Subtract(..)
        | DefinedOperation::Divide(..)
        | DefinedOperation::Modulo(..)
        | DefinedOperation::Power(..) => {
            return Err(format!("at {at} holds operands"));
        }
    })
}

/// The paths a `countPresent` lists (`count_present_paths`).
fn count_present_paths(paths: &[DefinedRulePath], at: &mut String) -> Result<Vec<String>, String> {
    if paths.len() < 2 {
        return Err(format!("at {at} must list two or more property paths"));
    }
    let base = at.len();
    let mut parsed = Vec::with_capacity(paths.len());
    let mut seen = BTreeMap::new();
    for (index, path) in paths.iter().enumerate() {
        // Writing to a `String` cannot fail
        let _ = write!(at, "[{index}]");
        let path = rule_path(path, at)?;
        if let Some(earlier) = seen.insert(path.clone(), index) {
            return Err(format!(
                "at {at} repeats the path at {}[{earlier}]",
                &at[..base]
            ));
        }
        parsed.push(path);
        at.truncate(base);
    }
    Ok(parsed)
}

/// A `countOf` (no `property`) or a `sumOf` (`parse_aggregate`).
fn aggregate(
    document_type: &str,
    property: Option<&String>,
    filter: Option<&DefinedFilter>,
    at: &mut String,
    context: &ParseContext,
) -> Result<AggregateRead, String> {
    let sum = property.is_some();
    if document_type.is_empty() {
        return Err(format!("at {at} must name a document type first"));
    }
    let kind = match property {
        None => AggregateKind::Count,
        Some(property) => {
            if property.is_empty() {
                return Err(format!("at {at} must name the property to total second"));
            }
            AggregateKind::Sum {
                property: property.to_string(),
            }
        }
    };
    let mut bindings = BTreeMap::new();
    if let Some(filter) = filter {
        let base = at.len();
        // Writing to a `String` cannot fail
        let _ = write!(at, "[{}]", if sum { 2 } else { 1 });
        if filter.is_empty() {
            return Err(format!(
                "at {at} must match its documents by one or more keys: {{ key: value, ... }}"
            ));
        }
        for (key, binding) in filter.iter() {
            if key.is_empty() {
                return Err(format!(
                    "at {at} holds the key {}, but a key is a property path of the type or \
                     $ownerId",
                    Value::Text(key.to_string()).non_qualified_string_representation()
                ));
            }
            if key.starts_with('$') && key != OWNER_ID {
                return Err(format!(
                    "at {at} matches by {key}, but the one system value a key names is $ownerId"
                ));
            }
            let binding = match binding {
                DefinedBinding::Property(path) if path == OWNER_ID => AggregateBinding::Owner,
                DefinedBinding::Property(path) if path == DOCUMENT_ID => AggregateBinding::Id,
                DefinedBinding::Property(path) if stored_version_path(path).is_some() => {
                    return Err(format!(
                        "at {at}.{key} takes {path}, but a total matches its documents by the \
                         document being written, never the stored version it replaces"
                    ))
                }
                DefinedBinding::Property(path) if path.starts_with('$') => {
                    return Err(format!(
                        "at {at}.{key} takes {path}, but the system values a key takes are \
                         $ownerId and $id"
                    ))
                }
                DefinedBinding::Property(path) => AggregateBinding::Property {
                    kind: aggregate_binding_kind(
                        (context.property_kind)(path),
                        context.platform_version,
                    )?,
                    path: path.clone(),
                },
                DefinedBinding::Integer(integer) => AggregateBinding::Integer(integer_value(
                    &written_integer(integer),
                    &format!("{at}.{key}"),
                )?),
                DefinedBinding::Constant(constant) => {
                    AggregateBinding::Constant(constant.constant.clone())
                }
                DefinedBinding::Elements(elements) if aggregate_elements_parsed(context)? => {
                    let path = &elements.array;
                    if path.is_empty() || path.starts_with('$') {
                        return Err(format!(
                            "at {at}.{key} takes any element of \"{path}\", but an \"in\" \
                             names a typed array property of the document being written"
                        ));
                    }
                    if bindings
                        .values()
                        .any(|bound| matches!(bound, AggregateBinding::Elements { .. }))
                    {
                        return Err(format!(
                            "at {at} matches two keys by the elements of an array, but a \
                             total takes one \"in\""
                        ));
                    }
                    AggregateBinding::Elements {
                        kind: (context.property_kind)(path),
                        path: path.clone(),
                    }
                }
                DefinedBinding::Elements(_) => {
                    return Err(aggregate_binding_error(at, key, context)?)
                }
            };
            if bindings.insert(key.to_string(), binding).is_some() {
                return Err(format!("at {at} matches by {key} twice"));
            }
        }
        at.truncate(base);
    }
    Ok(AggregateRead {
        kind,
        of_own_type: document_type == context.document_type_name,
        document_type: document_type.to_string(),
        filter: bindings,
    })
}

/// Exactly two operands (`operand_pair`).
fn operand_pair(
    left: &DefinedExpression,
    right: &DefinedExpression,
    at: &mut String,
    depth: usize,
    context: &ParseContext,
) -> Result<(ConstraintExpression, ConstraintExpression), String> {
    let base = at.len();
    at.push_str("[0]");
    let left = expression(left, at, depth, context)?;
    at.truncate(base);
    at.push_str("[1]");
    let right = expression(right, at, depth, context)?;
    at.truncate(base);
    Ok((left, right))
}

/// Two or more operands (`operand_list`).
fn operand_list(
    operands: &[impl std::ops::Deref<Target = DefinedExpression>],
    at: &mut String,
    depth: usize,
    context: &ParseContext,
) -> Result<Vec<ConstraintExpression>, String> {
    if operands.len() < 2 {
        return Err(format!("at {at} must list two or more operands"));
    }
    let base = at.len();
    let mut expressions = Vec::with_capacity(operands.len());
    for (index, operand) in operands.iter().enumerate() {
        // Writing to a `String` cannot fail
        let _ = write!(at, "[{index}]");
        expressions.push(expression(operand, at, depth, context)?);
        at.truncate(base);
    }
    Ok(expressions)
}
