//! The `when` of a document permission rule: one `propertyConstraints` condition, whose
//! grammar reads `$actorId` ([`ACTOR_ID`]), the identity that signs the transition, as an
//! identifier operand, held to two more rules.
//!
//! * **Absent values are guarded.** A condition reads a property the document leaves out as
//!   0, or as equal to nothing, which for a permission would be a grant by accident. So every
//!   read of a value the document may leave out ([`unguarded_read`]) must be covered: wrapped
//!   in `ifAbsent` with a default the author writes, or made irrelevant when the value is
//!   absent by a guard placed before it, testing exactly the path it reads: a `present` in an
//!   `allOf`, an `absent` in an `anyOf`, the `present` condition of an `ifThen` or
//!   `ifThenElse` for its `then` branch, or the `absent` condition of an `ifThenElse` for its
//!   `else` branch. The check reads the condition as written, since a default written as 0
//!   parses as the default a bare path takes.
//! * **Reads fit the actions** ([`action_read_error`]). A create and a delete or erase have
//!   no stored version to read through `$old.`; a rule granting a delete or an erase with
//!   another action reads no value of the document, whose bare paths name different documents
//!   for the two; a create of a type with a contested index reads no total, since it is
//!   authorized when submitted and the award that writes it later is not judged again; and no
//!   condition reads a document a reference points at.

use super::{
    actor_operand_parsed, parse_condition, single_entry, ConstraintComparison, ContainsNeedle,
    EqualityKind, ParseContext, PropertyConstraint, PropertyRead, ABS, ABSENT, ADD, ALL_OF, ANY_OF,
    BYTE_AT, BYTE_LENGTH, CONST, CONTAINS, COUNT, COUNT_OF, COUNT_PRESENT, DIVIDE, ENDS_WITH,
    IF_ABSENT, IF_THEN, IF_THEN_ELSE, IN, LENGTH, MAX, MIN, MODULO, MULTIPLY, NOT, NOT_IN, POWER,
    PRESENT, REFERENCED, STARTS_WITH, STORED_DOCUMENT_PREFIX, SUBTRACT, SUM_OF,
};
use crate::data_contract::document_type::permissions::{DocumentAction, ACTOR_ID};
use crate::document::property_names::OWNER_ID;
use crate::ProtocolError;
use platform_value::Value;
use platform_version::version::PlatformVersion;
use std::collections::BTreeSet;
use std::fmt::Write;

/// Reads the `when` `condition` of a permission rule of the document type
/// `document_type_name` granting `actions`, with the grammar and the shape rules of a
/// `propertyConstraints` condition ([`super::parse_property_constraint_condition`]), which reads
/// `$actorId` as an identifier operand, and holds it to the rules of this module.
/// `property_kind` is as there; `absent_able` says whether a path the condition reads, through
/// `$old.` or not, names a value the document may leave out; `contested` whether the type has
/// a contested index. The error is the rest of a message naming the condition. What the paths
/// name is checked against the parsed document type by parser generation 5.
///
/// Versioned on `parse_permission_condition`. Only parser generation 5 calls it, and a table
/// selecting that parser selects a generation here, so `None` or an unknown generation is a
/// mis-built table: an internal error, the outer `Err`, never a refusal of the contract.
#[allow(clippy::too_many_arguments)]
pub(in crate::data_contract) fn parse_permission_condition(
    condition: &Value,
    actions: &BTreeSet<DocumentAction>,
    contested: bool,
    document_type_name: &str,
    property_kind: &dyn Fn(&str) -> Option<EqualityKind>,
    absent_able: &dyn Fn(&str) -> bool,
    platform_version: &PlatformVersion,
) -> Result<Result<PropertyConstraint, String>, ProtocolError> {
    match platform_version
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .parse_permission_condition
    {
        Some(0) => {
            // The `when` reads `$actorId` through the rule grammar the version selects: a table
            // pairing this generation with a rule parse that does not read it is mis-built
            if !actor_operand_parsed(platform_version).unwrap_or(false) {
                return Err(ProtocolError::CorruptedCodeExecution(
                    "parse_permission_condition 0 is selected beside a \
                     parse_property_constraints generation that does not read $actorId"
                        .to_string(),
                ));
            }
            Ok(parse_permission_condition_v0(
                condition,
                actions,
                contested,
                document_type_name,
                property_kind,
                absent_able,
                platform_version,
            ))
        }
        None => Err(ProtocolError::UnknownVersionError(
            "parse_permission_condition is not active at a protocol version whose parser reads \
             permissions"
                .to_string(),
        )),
        Some(version) => Err(ProtocolError::UnknownVersionMismatch {
            method: "parse_permission_condition".to_string(),
            known_versions: vec![0],
            received: version,
        }),
    }
}

#[allow(clippy::too_many_arguments)]
fn parse_permission_condition_v0(
    condition: &Value,
    actions: &BTreeSet<DocumentAction>,
    contested: bool,
    document_type_name: &str,
    property_kind: &dyn Fn(&str) -> Option<EqualityKind>,
    absent_able: &dyn Fn(&str) -> bool,
    platform_version: &PlatformVersion,
) -> Result<PropertyConstraint, String> {
    // `$actorId`, the identity signing the transition, is an identifier operand of the rule
    // grammar the version selects (`parse_property_constraints` 2), which every version
    // selecting this generation selects
    let context = ParseContext::new(document_type_name, property_kind, platform_version)?;
    let parsed = parse_condition(condition, &mut String::new(), 0, &context)?;
    if let Some(error) = action_read_error(&parsed, actions, contested) {
        return Err(error);
    }
    if let Some((path, at)) = unguarded_read(condition, absent_able) {
        let at = if at.is_empty() {
            String::new()
        } else {
            format!(" at {at}")
        };
        return Err(format!(
            "reads \"{path}\"{at}, which the document may leave out, without a guard: a value \
             left out reads as a default, which must never decide a permission. Wrap the read \
             in ifAbsent with a default, or guard it before the read with a present in an \
             allOf, an absent in an anyOf, the present condition of an ifThen or ifThenElse for \
             its then branch, or the absent condition of an ifThenElse for its else branch"
        ));
    }
    Ok(parsed)
}

/// Why the parsed condition `condition` of a rule granting `actions` reads what it may not,
/// `None` when it reads nothing it may not (see the module documentation).
fn action_read_error(
    condition: &PropertyConstraint,
    actions: &BTreeSet<DocumentAction>,
    contested: bool,
) -> Option<String> {
    if condition.reads_referenced() {
        return Some(
            "reads a value of the document a reference points at, which a permission \
             condition does not read"
                .to_string(),
        );
    }
    for (path, read) in condition.own_property_reads() {
        if path == ACTOR_ID && read == PropertyRead::Identifier {
            continue;
        }
        if path == ACTOR_ID {
            return Some(format!(
                "reads {ACTOR_ID} as a value it is not: the identity signing the transition \
                 is an identifier, compared by equal, notEqual, in and notIn"
            ));
        }
        if path.strip_prefix(STORED_DOCUMENT_PREFIX) == Some(ACTOR_ID) {
            return Some(format!(
                "reads {path}, but {ACTOR_ID} is the identity signing the transition, which a \
                 stored document does not hold"
            ));
        }
    }
    let no_stored_version = [
        DocumentAction::Create,
        DocumentAction::Delete,
        DocumentAction::Erase,
    ]
    .into_iter()
    .find(|action| actions.contains(action));
    if let Some(action) = no_stored_version {
        if condition.reads_stored() {
            return Some(format!(
                "reads the stored version through {STORED_DOCUMENT_PREFIX}, but the rule grants \
                 {action}, which has none: a create reads the document written, and a delete or \
                 an erase reads the stored document through its plain paths"
            ));
        }
    }
    let removes =
        actions.contains(&DocumentAction::Delete) || actions.contains(&DocumentAction::Erase);
    let other = actions
        .iter()
        .any(|action| !matches!(action, DocumentAction::Delete | DocumentAction::Erase));
    if removes && other {
        let reads_document = condition
            .own_property_reads()
            .into_iter()
            .any(|(path, _)| path != ACTOR_ID)
            || !condition.system_reads().is_empty()
            || condition.reads_owner();
        if reads_document {
            return Some(
                "reads a value of the document, but the rule grants a delete or an erase with \
                 another action, and its plain paths would name a different document for each: \
                 declare a rule for each"
                    .to_string(),
            );
        }
    }
    if contested
        && actions.contains(&DocumentAction::Create)
        && !condition.aggregate_reads().is_empty()
    {
        return Some(
            "reads a countOf or sumOf total, but the rule grants a create of a type with a \
             contested index: a contested create is authorized when it is submitted, before \
             the write any total would count"
                .to_string(),
        );
    }
    None
}

/// The first read of `condition`, as written, of a path `absent_able` says the document may
/// leave out, that neither an `ifAbsent` default nor a guard placed before it covers (see the
/// module documentation), with where it sits; `None` when every such read is covered. A
/// `present`, an `absent` and a `countPresent` test whether a value is there, and read none.
/// The condition has been parsed, so its shape is the grammar's.
fn unguarded_read(
    condition: &Value,
    absent_able: &dyn Fn(&str) -> bool,
) -> Option<(String, String)> {
    let mut guards = Vec::new();
    let mut at = String::new();
    GuardWalk {
        absent_able,
        guards: &mut guards,
        at: &mut at,
    }
    .condition(condition)
    .err()
}

/// Whether `key` is a condition of two operands: a comparison, `startsWith`, `endsWith` or
/// `contains`.
fn is_two_operand_condition(key: &str) -> bool {
    matches!(key, STARTS_WITH | ENDS_WITH | CONTAINS)
        || ConstraintComparison::ALL
            .into_iter()
            .any(|comparison| comparison.wire_name() == key)
}

/// The walk of [`unguarded_read`]: the paths guarded where it stands, and where that is.
struct GuardWalk<'a, 'b> {
    absent_able: &'a dyn Fn(&str) -> bool,
    guards: &'b mut Vec<String>,
    at: &'b mut String,
}

type Walked = Result<(), (String, String)>;

impl GuardWalk<'_, '_> {
    fn condition(&mut self, value: &Value) -> Walked {
        let Some((key, body)) = single_entry(value) else {
            return Ok(());
        };
        let parent = self.at.len();
        if !self.at.is_empty() {
            self.at.push('.');
        }
        self.at.push_str(key);
        let walked = match key {
            ALL_OF | ANY_OF => {
                // A direct `present` in an `allOf`, or `absent` in an `anyOf`, guards the
                // children after it: when the value is absent the combinator's result no
                // longer depends on them
                let guard_key = if key == ALL_OF { PRESENT } else { ABSENT };
                let held = self.guards.len();
                let walked = self.each(body, |walk, child| {
                    walk.condition(child)?;
                    if let Some((inner, path)) = single_entry(child) {
                        if let (true, Some(path)) = (inner == guard_key, path.as_text()) {
                            walk.guards.push(path.to_string());
                        }
                    }
                    Ok(())
                });
                self.guards.truncate(held);
                walked
            }
            NOT => self.condition(body),
            IF_THEN | IF_THEN_ELSE => self.if_then(body),
            PRESENT | ABSENT => Ok(()),
            IN | NOT_IN => match body.as_array().map(Vec::as_slice) {
                Some([operand, _values]) => self.indexed(0, |walk| walk.operand(operand)),
                _ => self.unread(key),
            },
            // The comparisons, `startsWith`, `endsWith` and `contains`: two operands
            key if is_two_operand_condition(key) => match body.as_array().map(Vec::as_slice) {
                Some([left, right]) => self
                    .indexed(0, |walk| walk.operand(left))
                    .and_then(|()| self.indexed(1, |walk| walk.operand(right))),
                _ => self.unread(key),
            },
            // A condition the walk does not know is refused, never taken as reading nothing
            key => self.unread(key),
        };
        self.at.truncate(parent);
        walked
    }

    /// An `ifThen` or `ifThenElse` listed as `body`: its condition is read as any condition
    /// is; a `present` condition guards the `then` branch, an `absent` one the `else` branch.
    fn if_then(&mut self, body: &Value) -> Walked {
        let Some(parts) = body.as_array() else {
            return Ok(());
        };
        let Some(condition) = parts.first() else {
            return Ok(());
        };
        self.indexed(0, |walk| walk.condition(condition))?;
        let guard = single_entry(condition)
            .and_then(|(key, path)| Some((key, path.as_text()?.to_string())));
        for (index, branch) in parts.iter().enumerate().skip(1) {
            let guarded_key = if index == 1 { PRESENT } else { ABSENT };
            let held = self.guards.len();
            if let Some((key, path)) = &guard {
                if key == &guarded_key {
                    self.guards.push(path.clone());
                }
            }
            let walked = self.indexed(index, |walk| walk.condition(branch));
            self.guards.truncate(held);
            walked?;
        }
        Ok(())
    }

    fn operand(&mut self, value: &Value) -> Walked {
        if let Some(path) = value.as_text() {
            return self.read(path);
        }
        if value.is_integer() || value.is_float() {
            return Ok(());
        }
        let Some((key, body)) = single_entry(value) else {
            return self.unread("an operand of no known form");
        };
        let parent = self.at.len();
        if !self.at.is_empty() {
            self.at.push('.');
        }
        self.at.push_str(key);
        let walked = match key {
            // A default the author writes, a constant, a presence count and a referenced
            // document's value (refused in a permission condition) read no value left out
            IF_ABSENT | CONST | COUNT_PRESENT | REFERENCED => Ok(()),
            ADD | MULTIPLY | MIN | MAX | SUBTRACT | DIVIDE | MODULO | POWER => {
                self.each(body, |walk, operand| walk.operand(operand))
            }
            ABS => {
                if body.as_array().is_some() {
                    self.each(body, |walk, operand| walk.operand(operand))
                } else {
                    self.operand(body)
                }
            }
            LENGTH | BYTE_LENGTH | COUNT => match body.as_text() {
                Some(path) => self.read(path),
                None => self.unread(key),
            },
            BYTE_AT => match body.as_array().and_then(|parts| parts.first()) {
                Some(path) => self.indexed(0, |walk| walk.operand(path)),
                None => self.unread(key),
            },
            // A total matching a key by the elements of an array of the document reads that
            // array, which counts nothing when the document leaves it out; every other value
            // a filter binds is required of the document. `countOf` takes its filter second,
            // `sumOf` third, after the summed property
            COUNT_OF | SUM_OF => {
                let filter_index = if key == SUM_OF { 2 } else { 1 };
                let filter = body.as_array().and_then(|parts| parts.get(filter_index));
                let mut walked = Ok(());
                if let Some(Value::Map(entries)) = filter {
                    for (_, binding) in entries {
                        if let Some(("in", path)) = single_entry(binding) {
                            if let Some(path) = path.as_text() {
                                walked = self.read(path);
                                if walked.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                }
                walked
            }
            // An operand the walk does not know is refused, never taken as reading nothing
            key => self.unread(key),
        };
        self.at.truncate(parent);
        walked
    }

    /// The refusal of `what`, a condition or an operand the walk cannot place, which the parse
    /// admits only in the forms walked above: refused rather than taken as reading nothing.
    fn unread(&self, what: &str) -> Walked {
        Err((
            format!("{what}, which the guard check does not read"),
            self.at.clone(),
        ))
    }

    fn read(&mut self, path: &str) -> Walked {
        if (self.absent_able)(path) && !self.guards.iter().any(|guard| guard == path) {
            return Err((path.to_string(), self.at.clone()));
        }
        Ok(())
    }

    /// Walks every item of the list `body` with `walk`, each at its index.
    fn each(&mut self, body: &Value, mut walk: impl FnMut(&mut Self, &Value) -> Walked) -> Walked {
        let Some(items) = body.as_array() else {
            return Ok(());
        };
        for (index, item) in items.iter().enumerate() {
            self.indexed(index, |this| walk(this, item))?;
        }
        Ok(())
    }

    /// Runs `walk` with `[index]` appended to where the walk stands.
    fn indexed(&mut self, index: usize, walk: impl FnOnce(&mut Self) -> Walked) -> Walked {
        let parent = self.at.len();
        // Writing to a `String` cannot fail
        let _ = write!(self.at, "[{index}]");
        let walked = walk(self);
        self.at.truncate(parent);
        walked
    }
}

impl PropertyConstraint {
    /// The condition with every identifier read of `$actorId` read as `$ownerId` instead: what
    /// the reads of a permission condition are checked as against the document type, both
    /// being identifiers the system gives a condition and never properties of the document.
    pub(in crate::data_contract) fn with_actor_read_as_owner(&self) -> PropertyConstraint {
        let owner = |path: &String| {
            if path == ACTOR_ID {
                OWNER_ID.to_string()
            } else {
                path.clone()
            }
        };
        match self {
            PropertyConstraint::IdentifierCompare {
                comparison,
                path,
                value,
            } => PropertyConstraint::IdentifierCompare {
                comparison: *comparison,
                path: owner(path),
                value: *value,
            },
            PropertyConstraint::IdentifierCompareProperties {
                comparison,
                left,
                right,
            } => PropertyConstraint::IdentifierCompareProperties {
                comparison: *comparison,
                left: owner(left),
                right: owner(right),
            },
            PropertyConstraint::IdentifierIn { path, values } => PropertyConstraint::IdentifierIn {
                path: owner(path),
                values: values.clone(),
            },
            PropertyConstraint::Contains {
                array,
                needle: ContainsNeedle::IdentifierProperty(path),
            } => PropertyConstraint::Contains {
                array: array.clone(),
                needle: ContainsNeedle::IdentifierProperty(owner(path)),
            },
            PropertyConstraint::AnyOf(conditions) => PropertyConstraint::AnyOf(
                conditions
                    .iter()
                    .map(PropertyConstraint::with_actor_read_as_owner)
                    .collect(),
            ),
            PropertyConstraint::AllOf(conditions) => PropertyConstraint::AllOf(
                conditions
                    .iter()
                    .map(PropertyConstraint::with_actor_read_as_owner)
                    .collect(),
            ),
            PropertyConstraint::Not(condition) => {
                PropertyConstraint::Not(Box::new(condition.with_actor_read_as_owner()))
            }
            PropertyConstraint::NotIn(condition) => {
                PropertyConstraint::NotIn(Box::new(condition.with_actor_read_as_owner()))
            }
            PropertyConstraint::IfThen {
                condition,
                then,
                otherwise,
            } => PropertyConstraint::IfThen {
                condition: Box::new(condition.with_actor_read_as_owner()),
                then: Box::new(then.with_actor_read_as_owner()),
                otherwise: otherwise
                    .as_ref()
                    .map(|otherwise| Box::new(otherwise.with_actor_read_as_owner())),
            },
            // Every other condition compares no identifier path
            PropertyConstraint::Compare { .. }
            | PropertyConstraint::In { .. }
            | PropertyConstraint::TextCompare { .. }
            | PropertyConstraint::TextCompareProperties { .. }
            | PropertyConstraint::TextIn { .. }
            | PropertyConstraint::TextAffix { .. }
            | PropertyConstraint::BytesAffix { .. }
            | PropertyConstraint::Contains { .. }
            | PropertyConstraint::Present(_)
            | PropertyConstraint::Absent(_) => self.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_value::platform_value;

    /// `strikes`, `score`, `flag` and `flags` may be left out; `title` may not.
    fn absent_able(path: &str) -> bool {
        let path = path.strip_prefix(STORED_DOCUMENT_PREFIX).unwrap_or(path);
        matches!(path, "strikes" | "score" | "flag" | "flags")
    }

    fn unguarded(condition: Value) -> Option<(String, String)> {
        unguarded_read(&condition, &absent_able)
    }

    #[test]
    fn should_accept_the_guarded_reads_of_every_guard_form() {
        for condition in [
            platform_value!({ "allOf": [ { "present": "$old.strikes" }, { "lessThan": ["$old.strikes", 3] } ] }),
            platform_value!({ "anyOf": [ { "absent": "$old.flag" }, { "notEqual": ["$old.flag", { "const": "x" }] } ] }),
            platform_value!({ "ifThen": [ { "present": "$old.score" }, { "greaterThanOrEqual": ["$old.score", 10] } ] }),
            platform_value!({ "allOf": [ { "present": "$old.flags" }, { "not": { "greaterThan": [{ "count": "$old.flags" }, 2] } } ] }),
            platform_value!({ "lessThan": [{ "ifAbsent": ["$old.strikes", 99] }, 3] }),
            platform_value!({ "ifThenElse": [ { "absent": "score" }, { "equal": ["title", { "const": "x" }] }, { "greaterThan": ["score", 0] } ] }),
            platform_value!({ "equal": ["title", { "const": "x" }] }),
        ] {
            assert_eq!(unguarded(condition.clone()), None, "{condition:?}");
        }
    }

    /// The refused examples: no guard, both wrong polarities, the guard after the read, the
    /// read in the branch taken exactly when the value is absent, and a guard of another path.
    #[test]
    fn should_refuse_every_unguarded_read() {
        for (condition, path) in [
            (
                platform_value!({ "lessThan": ["$old.strikes", 3] }),
                "$old.strikes",
            ),
            (
                platform_value!({ "anyOf": [ { "present": "$old.strikes" }, { "lessThan": ["$old.strikes", 3] } ] }),
                "$old.strikes",
            ),
            (
                platform_value!({ "allOf": [ { "absent": "$old.strikes" }, { "lessThan": ["$old.strikes", 3] } ] }),
                "$old.strikes",
            ),
            (
                platform_value!({ "allOf": [ { "lessThan": ["$old.strikes", 3] }, { "present": "$old.strikes" } ] }),
                "$old.strikes",
            ),
            (
                platform_value!({ "ifThenElse": [ { "present": "$old.score" }, { "greaterThan": ["$old.score", 5] }, { "greaterThan": ["$old.score", 0] } ] }),
                "$old.score",
            ),
            (
                platform_value!({ "allOf": [ { "present": "strikes" }, { "lessThan": ["$old.strikes", 3] } ] }),
                "$old.strikes",
            ),
            (
                platform_value!({ "equal": ["$old.strikes", 0] }),
                "$old.strikes",
            ),
            (
                platform_value!({ "not": { "greaterThanOrEqual": ["$old.strikes", 3] } }),
                "$old.strikes",
            ),
            (
                platform_value!({ "lessThan": [{ "count": "$old.flags" }, 1] }),
                "$old.flags",
            ),
            (platform_value!({ "startsWith": ["flag", "title"] }), "flag"),
        ] {
            let found = unguarded(condition.clone());
            assert_eq!(
                found.map(|(read, _)| read),
                Some(path.to_string()),
                "{condition:?}"
            );
        }
    }

    /// A total whose filter matches a key by the elements of an array of the document reads
    /// that array: left out, the total counts nothing, so without a guard a default decides.
    /// `countOf` takes its filter second, `sumOf` third, after the summed property.
    #[test]
    fn should_refuse_an_unguarded_array_a_total_filters_by() {
        for condition in [
            platform_value!({ "lessThan": [{ "countOf": ["vote", { "pollId": { "in": "flags" } }] }, 5] }),
            platform_value!({ "lessThan": [{ "sumOf": ["vote", "weight", { "pollId": { "in": "flags" } }] }, 5] }),
        ] {
            assert_eq!(
                unguarded(condition.clone()).map(|(read, _)| read),
                Some("flags".to_string()),
                "{condition:?}"
            );
        }
        // Guarded, both read nothing left out
        for condition in [
            platform_value!({ "allOf": [ { "present": "flags" }, { "lessThan": [{ "countOf": ["vote", { "pollId": { "in": "flags" } }] }, 5] } ] }),
            platform_value!({ "allOf": [ { "present": "flags" }, { "lessThan": [{ "sumOf": ["vote", "weight", { "pollId": { "in": "flags" } }] }, 5] } ] }),
        ] {
            assert_eq!(unguarded(condition.clone()), None, "{condition:?}");
        }
    }

    /// Every form of §3.3 a condition reads a value through: refused unguarded, with where it
    /// sits, and admitted once a `present` before it in an `allOf` guards it. A form left out of
    /// the walk, or moved among those that read nothing, fails one of the two.
    #[test]
    fn should_refuse_an_unguarded_read_in_every_form_a_condition_reads() {
        for (condition, path, at) in [
            (
                platform_value!({ "in": ["flag", [{ "const": "a" }, { "const": "b" }]] }),
                "flag",
                "in[0]",
            ),
            (
                platform_value!({ "notIn": ["flag", [{ "const": "a" }, { "const": "b" }]] }),
                "flag",
                "notIn[0]",
            ),
            (
                platform_value!({ "lessThan": [{ "add": ["strikes", 1] }, 3] }),
                "strikes",
                "lessThan[0].add[0]",
            ),
            (
                platform_value!({ "lessThan": [{ "subtract": [10, "strikes"] }, 3] }),
                "strikes",
                "lessThan[0].subtract[1]",
            ),
            (
                platform_value!({ "lessThan": [{ "multiply": ["strikes", 2] }, 3] }),
                "strikes",
                "lessThan[0].multiply[0]",
            ),
            (
                platform_value!({ "lessThan": [{ "divide": ["strikes", 2] }, 3] }),
                "strikes",
                "lessThan[0].divide[0]",
            ),
            (
                platform_value!({ "lessThan": [{ "modulo": ["strikes", 2] }, 1] }),
                "strikes",
                "lessThan[0].modulo[0]",
            ),
            (
                platform_value!({ "lessThan": [{ "power": ["strikes", 2] }, 9] }),
                "strikes",
                "lessThan[0].power[0]",
            ),
            (
                platform_value!({ "lessThan": [{ "min": [5, "strikes"] }, 3] }),
                "strikes",
                "lessThan[0].min[1]",
            ),
            (
                platform_value!({ "lessThan": [{ "max": ["strikes", 0] }, 3] }),
                "strikes",
                "lessThan[0].max[0]",
            ),
            (
                platform_value!({ "lessThan": [{ "abs": "score" }, 3] }),
                "score",
                "lessThan[0].abs",
            ),
            (
                platform_value!({ "greaterThan": [{ "length": "flag" }, 0] }),
                "flag",
                "greaterThan[0].length",
            ),
            (
                platform_value!({ "greaterThan": [{ "byteLength": "flag" }, 0] }),
                "flag",
                "greaterThan[0].byteLength",
            ),
            (
                platform_value!({ "equal": [{ "byteAt": ["flag", 0] }, 1] }),
                "flag",
                "equal[0].byteAt[0]",
            ),
            (
                platform_value!({ "endsWith": ["flag", { "const": "x" }] }),
                "flag",
                "endsWith[0]",
            ),
            (
                platform_value!({ "contains": ["flags", { "const": "x" }] }),
                "flags",
                "contains[0]",
            ),
            (
                platform_value!({ "ifThen": [{ "lessThan": ["strikes", 3] }, { "equal": ["title", { "const": "x" }] }] }),
                "strikes",
                "ifThen[0].lessThan[0]",
            ),
        ] {
            assert_eq!(
                unguarded(condition.clone()),
                Some((path.to_string(), at.to_string())),
                "{condition:?}"
            );
            let guarded = platform_value!({ "allOf": [{ "present": path }, condition.clone()] });
            assert_eq!(unguarded(guarded), None, "guarded: {condition:?}");
        }
    }

    /// A guard holds inside the combinator or branch that places it, and nowhere else: a read
    /// after the `allOf` holding the guard, beside the `ifThen` whose condition guards its own
    /// branch, or in the branch an `absent` condition leaves to an absent value, is unguarded.
    #[test]
    fn should_not_carry_a_guard_out_of_the_combinator_that_holds_it() {
        for (condition, path, at) in [
            (
                platform_value!({ "anyOf": [
                    { "allOf": [{ "present": "strikes" }, { "lessThan": ["strikes", 3] }] },
                    { "lessThan": ["strikes", 5] }
                ] }),
                "strikes",
                "anyOf[1].lessThan[0]",
            ),
            (
                platform_value!({ "allOf": [
                    { "ifThen": [{ "present": "score" }, { "greaterThan": ["score", 1] }] },
                    { "greaterThan": ["score", 0] }
                ] }),
                "score",
                "allOf[1].greaterThan[0]",
            ),
            (
                platform_value!({ "ifThen": [{ "absent": "score" }, { "greaterThan": ["score", 0] }] }),
                "score",
                "ifThen[1].greaterThan[0]",
            ),
        ] {
            assert_eq!(
                unguarded(condition.clone()),
                Some((path.to_string(), at.to_string())),
                "{condition:?}"
            );
        }
    }

    /// A condition or an operand of a form the walk does not know is refused, never taken as
    /// reading nothing.
    #[test]
    fn should_refuse_a_condition_form_the_guard_check_does_not_read() {
        for (condition, at) in [
            (
                platform_value!({ "matchesNothing": ["strikes", 1] }),
                "matchesNothing",
            ),
            (
                platform_value!({ "lessThan": [{ "newOperand": "strikes" }, 3] }),
                "lessThan[0].newOperand",
            ),
        ] {
            let (reason, found_at) =
                unguarded(condition.clone()).expect("an unknown form is refused");
            assert!(
                reason.contains("which the guard check does not read"),
                "{condition:?}: {reason}"
            );
            assert_eq!(found_at, at, "{condition:?}");
        }
    }

    #[test]
    fn should_place_the_unguarded_read_in_the_condition() {
        let (path, at) = unguarded(platform_value!({
            "ifThenElse": [ { "present": "$old.score" }, { "greaterThan": ["$old.score", 5] }, { "greaterThan": ["$old.score", 0] } ]
        }))
        .expect("the else branch reads the score unguarded");
        assert_eq!(path, "$old.score");
        assert_eq!(at, "ifThenElse[2].greaterThan[0]");
    }
}
