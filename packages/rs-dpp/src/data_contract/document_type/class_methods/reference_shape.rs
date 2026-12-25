//! Limits of what a definition writes that every build of DPP holds, whatever its features: the
//! length of each list and text a reference names, the names a path is made of, and the system
//! times a `where` bound may read.
//!
//! The typed check of a definition ([`typed_schema_check`](super::try_from_schema)), which only
//! a build with `validation` holds, reads these limits from here, and so does the role compiler,
//! which every build runs: a shared role's leaf is held to the shape a reference keeps
//! ([`role_leaf_shape_refusal`]) in every build, so a role compiles, or does not, alike whatever
//! the build's features.

use crate::data_contract::document_type::definition::v0::reference::{
    ContractId, LookupFunction, LookupSource, Reference, WhereComparison, WhereCondition,
};
use crate::data_contract::document_type::definition::v0::support::{
    Integer, NameOrConstant, Scalar,
};
use crate::data_contract::document_type::permissions::ACTOR_ID;

/// The longest property path, a `findBy` or `where` name and the other short strings.
pub(in crate::data_contract::document_type::class_methods) const MAX_SHORT_TEXT_CHARS: usize = 256;
/// The longest document type name, slot name and the like.
pub(in crate::data_contract::document_type::class_methods) const MAX_NAME_CHARS: usize = 64;
/// The most names a ranking's `at`, a `terminal` or a `skipIfAbsent` lists, and the most
/// entries of a `findBy`, a `where` and a `chooseFirst` ordering.
pub(in crate::data_contract::document_type::class_methods) const MAX_LISTED: usize = 10;
/// The most parameters of a function, and the most names of an `entryPayload`.
pub(in crate::data_contract::document_type::class_methods) const MAX_PARAMS: usize = 16;
/// The most members of a `where` `in`.
pub(in crate::data_contract::document_type::class_methods) const MAX_WHERE_IN: usize = 30;

/// The system timestamps a rule or a `where` bound may read.
pub(in crate::data_contract::document_type::class_methods) const TIMESTAMP_PROPERTIES: [&str; 9] = [
    "$createdAt",
    "$updatedAt",
    "$transferredAt",
    "$createdAtBlockHeight",
    "$updatedAtBlockHeight",
    "$transferredAtBlockHeight",
    "$createdAtCoreBlockHeight",
    "$updatedAtCoreBlockHeight",
    "$transferredAtCoreBlockHeight",
];

/// The prefix of a name read from the referring document, `$self.<property>`.
const REFERRING_DOCUMENT_PREFIX: &str = "$self.";

/// Words joined by dots, as the meta-schema's property path pattern reads them.
pub(in crate::data_contract::document_type::class_methods) fn is_path(text: &str) -> bool {
    text.split('.').all(is_word)
}

/// A name of 1 to 64 ASCII letters, digits and underscores.
pub(in crate::data_contract::document_type::class_methods) fn is_word(text: &str) -> bool {
    (1..=64).contains(&text.len()) && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A property path of at most 256 characters, as the schema check reads one.
pub(in crate::data_contract::document_type::class_methods) fn is_short_path(text: &str) -> bool {
    text.chars().count() <= MAX_SHORT_TEXT_CHARS && is_path(text)
}

/// A refusal of the leaf at `at`, a path of keywords and names joined by dots, with why.
type Refused = Result<(), (String, String)>;

/// `segment` appended to the path `at`.
fn under(at: &str, segment: impl std::fmt::Display) -> String {
    if at.is_empty() {
        segment.to_string()
    } else {
        format!("{at}.{segment}")
    }
}

/// Refuses the value at `at` with `message` unless `holds`.
fn ensure(holds: bool, at: &str, message: impl FnOnce() -> String) -> Refused {
    if holds {
        Ok(())
    } else {
        Err((at.to_string(), message()))
    }
}

/// A list at `at` of `minimum` to `maximum` entries, which `count` it holds.
fn count(count: usize, minimum: usize, maximum: usize, at: &str) -> Refused {
    ensure((minimum..=maximum).contains(&count), at, || {
        format!("{count} entries are not {minimum} to {maximum}")
    })
}

/// A text at `at` of `minimum` to `maximum` characters.
fn text_length(text: &str, minimum: usize, maximum: usize, at: &str) -> Refused {
    ensure(
        (minimum..=maximum).contains(&text.chars().count()),
        at,
        || format!("\"{text}\" is not of {minimum} to {maximum} characters"),
    )
}

/// A name of 1 to 64 letters, digits and underscores at `at`.
fn word(text: &str, at: &str) -> Refused {
    ensure(is_word(text), at, || {
        format!("\"{text}\" is not a name of 1 to 64 letters, digits and underscores")
    })
}

/// Whether `text` names the writer of a role's reference: `$ownerId` or `$actorId`.
fn is_writer_name(text: &str) -> bool {
    text == "$ownerId" || text == ACTOR_ID
}

/// Whether `text` is a short text that `admits`.
fn short_text_admitted(text: &str, admits: impl Fn(&str) -> bool) -> bool {
    (1..=MAX_SHORT_TEXT_CHARS).contains(&text.chars().count()) && admits(text)
}

/// Whether `text` is `.`, the writer or a short property path: what a lookup reads.
fn is_lookup_read(text: &str) -> bool {
    text == "." || is_writer_name(text) || is_short_path(text)
}

/// Why the leaf `reference` of a shared role breaks the shape a reference keeps, `None` where it
/// keeps it: the rules the typed check of a definition makes of the keywords a role leaf takes,
/// `contractId`, `documentType`, `inList`, `findBy` and `where`, checked in that order, with the
/// writer named `$ownerId` or `$actorId`. Each is a rule of the grammar, whatever the protocol
/// version and the build's features: a role compiles only within the shape an `ownerRefersTo`
/// keeps, an `in` of at most 30 values, lists and names of bounded length. The refusal names
/// where in the leaf the rule is broken.
pub(in crate::data_contract::document_type::class_methods) fn role_leaf_shape_refusal(
    reference: &Reference,
) -> Option<String> {
    leaf_shape(reference)
        .err()
        .map(|(at, message)| format!("breaks the shape of a reference at {at}: {message}"))
}

fn leaf_shape(reference: &Reference) -> Refused {
    if let Some(contract_id) = &reference.contract_id {
        let at = "contractId";
        match contract_id {
            ContractId::Text(text) => match text.strip_prefix(REFERRING_DOCUMENT_PREFIX) {
                Some(property) => word(property, at)?,
                None => {
                    let length = text.chars().count();
                    let base58 = text
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() && !matches!(c, '0' | 'O' | 'I' | 'l'));
                    ensure((32..=44).contains(&length) && base58, at, || {
                        format!("\"{text}\" is not a contract id")
                    })?
                }
            },
            ContractId::Bytes(_) => {}
        }
    }
    if let Some(document_type) = &reference.document_type {
        let named = document_type
            .strip_prefix(REFERRING_DOCUMENT_PREFIX)
            .unwrap_or(document_type);
        word(named, "documentType")?;
    }
    if let Some(path) = &reference.in_list {
        ensure(is_short_path(path), "inList", || {
            format!("\"{path}\" is not a property path")
        })?;
    }
    if let Some(find_by) = &reference.find_by {
        count(find_by.len(), 1, MAX_LISTED, "findBy")?;
        for (name, source) in find_by.iter() {
            let at = under("findBy", name);
            text_length(name, 1, MAX_SHORT_TEXT_CHARS, &at)?;
            match source {
                LookupSource::Property(text) => ensure(is_lookup_read(text), &at, || {
                    format!("\"{text}\" is not `.`, `$ownerId` or a property path")
                })?,
                LookupSource::Function(function) => lookup_function(function, &at)?,
            }
        }
    }
    if let Some(conditions) = &reference.conditions {
        count(conditions.len(), 1, MAX_LISTED, "where")?;
        for (name, condition) in conditions.iter() {
            let at = under("where", name);
            ensure(
                name.chars().count() <= MAX_SHORT_TEXT_CHARS
                    && (is_path(name) || matches!(name, "$ownerId" | "$creatorId" | "$id")),
                &at,
                || format!("\"{name}\" is not a property, `$ownerId`, `$creatorId` or `$id`"),
            )?;
            where_condition(condition, &at)?;
        }
    }
    Ok(())
}

/// A function a lookup key is computed with: 1 to 16 parameters, each a read or a literal of 1
/// to 64 characters.
fn lookup_function(function: &LookupFunction, at: &str) -> Refused {
    let at = under(at, "params");
    count(function.params.len(), 1, MAX_PARAMS, &at)?;
    for (index, param) in function.params.iter().enumerate() {
        let at = under(&at, index);
        match param {
            NameOrConstant::Name(text) => ensure(is_lookup_read(text), &at, || {
                format!("\"{text}\" is not `.`, `$ownerId` or a property path")
            })?,
            NameOrConstant::Constant(constant) => {
                text_length(&constant.constant, 1, MAX_NAME_CHARS, &at)?
            }
        }
    }
    Ok(())
}

/// What a `where` entry at `at` compares the referenced value with.
fn where_condition(condition: &WhereCondition, at: &str) -> Refused {
    match condition {
        WhereCondition::Property(text) => {
            ensure(is_writer_name(text) || is_short_path(text), at, || {
                format!("\"{text}\" is not `$ownerId` or a property path")
            })
        }
        WhereCondition::Comparison(comparison) => where_comparison(comparison, at),
    }
}

fn where_comparison(comparison: &WhereComparison, at: &str) -> Refused {
    match comparison {
        WhereComparison::Const(_) => Ok(()),
        WhereComparison::NotEqual(operand) => match operand {
            NameOrConstant::Name(text) => ensure(
                short_text_admitted(text, |text| is_writer_name(text) || is_path(text)),
                &under(at, "notEqual"),
                || format!("\"{text}\" is not `$ownerId` or a property path"),
            ),
            NameOrConstant::Constant(_) => Ok(()),
        },
        WhereComparison::In(members) => {
            let at = under(at, "in");
            let of_one_kind = members
                .iter()
                .all(|member| matches!(member, Scalar::Integer(_)))
                || members
                    .iter()
                    .all(|member| matches!(member, Scalar::Boolean(_)))
                || members
                    .iter()
                    .all(|member| matches!(member, Scalar::Text(_)));
            ensure(of_one_kind, &at, || {
                "the members are all integers, all booleans or all texts".to_string()
            })?;
            count(members.len(), 2, MAX_WHERE_IN, &at)?;
            // At most 30 members, compared pairwise by value
            let repeated = members.iter().enumerate().any(|(index, member)| {
                members[..index]
                    .iter()
                    .any(|earlier| same_value(earlier, member))
            });
            ensure(!repeated, &at, || "two entries are the same".to_string())
        }
        WhereComparison::GreaterThan(bound)
        | WhereComparison::GreaterThanOrEqual(bound)
        | WhereComparison::LessThan(bound)
        | WhereComparison::LessThanOrEqual(bound) => {
            let operator = match comparison {
                WhereComparison::GreaterThan(_) => "greaterThan",
                WhereComparison::GreaterThanOrEqual(_) => "greaterThanOrEqual",
                WhereComparison::LessThan(_) => "lessThan",
                _ => "lessThanOrEqual",
            };
            match bound {
                NameOrConstant::Name(text) => ensure(
                    short_text_admitted(text, |text| {
                        TIMESTAMP_PROPERTIES.contains(&text) || is_path(text)
                    }),
                    &under(at, operator),
                    || format!("\"{text}\" is not a timestamp or a property path"),
                ),
                NameOrConstant::Constant(_) => Ok(()),
            }
        }
        WhereComparison::Contains(text) => ensure(
            short_text_admitted(text, |text| is_writer_name(text) || is_path(text)),
            &under(at, "contains"),
            || format!("\"{text}\" is not `$ownerId` or a property path"),
        ),
        WhereComparison::ContainsAll(text) => {
            ensure(is_short_path(text), &under(at, "containsAll"), || {
                format!("\"{text}\" is not a property path")
            })
        }
    }
}

/// Whether two members of an `in` are one value, as the reference parse compares the literals it
/// reads: an integer by its value however it is written (`1`, `1.0` and `1e0` are one value, so
/// are `0` and `-0.0`), a boolean or a text as itself.
fn same_value(left: &Scalar, right: &Scalar) -> bool {
    match (left, right) {
        (Scalar::Integer(left), Scalar::Integer(right)) => {
            integer_value(left) == integer_value(right)
        }
        _ => left == right,
    }
}

/// The integer `integer` is. A whole number written with a fraction or an exponent is within
/// the range of a 128-bit integer and has no fraction, so the conversion is exact.
fn integer_value(integer: &Integer) -> i128 {
    match integer {
        Integer::Unsigned(value) => i128::from(*value),
        Integer::Signed(value) => i128::from(value.get()),
        Integer::Whole(value) => value.get() as i128,
    }
}
