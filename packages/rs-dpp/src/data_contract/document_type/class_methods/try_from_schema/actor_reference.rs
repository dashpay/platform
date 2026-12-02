//! Version 2 of `apply_property_reference`: version 1 plus `"$actorId"`, the identity that
//! signs the transition, read wherever version 1 reads the writer as `"$ownerId"`: a `findBy`
//! source, a param of a `findBy` or `validWhen` function, a `where` value, and the bound of a
//! `notEqual` or a `contains`.
//!
//! The actor is the writer of the shipped grammar under another name, so version 2 reads a
//! declaration by handing version 1 the declaration with each such `"$actorId"` written
//! `"$ownerId"`, and then marks each place it rewrote with the appended actor variant
//! ([`LookupKeySource::ActorId`], [`LookupKeyParam::Actor`], [`WhereNotEqualBound::Actor`],
//! [`WhereContainsBound::Actor`], and `"$actorId"` as the referring side of a `where`
//! equality). Every rule version 1 holds the writer to holds the actor alike, and the readers
//! of versions 0 and 1 are left as they are: they keep refusing `"$actorId"` as a system
//! property no reference reads.
//!
//! A `where` naming the writer twice as equalities, by both names or as the actor twice, names
//! one identity twice, and is refused. `"$actorId"` as the operand of a `containsAll` or an ordering is refused as version
//! 1 refuses `"$ownerId"` there: the actor is one identifier, which no list holds all of and no
//! ordering compares.

use crate::data_contract::document_type::permissions::ACTOR_ID;
use crate::data_contract::document_type::property::{
    DocumentPropertyReferenceTarget, DocumentReferenceLookup, LookupKeyParam, LookupKeySource,
    ReferenceCombinator, ReferenceOperands, WhereCondition, WhereContainsBound, WhereNotEqualBound,
};
use crate::data_contract::document_type::property_names;
use crate::data_contract::errors::DataContractError;
use crate::document::property_names::OWNER_ID;
use platform_value::Value;
use std::collections::{BTreeMap, BTreeSet};

/// The `where` keywords whose operand the actor can not be.
const NO_ACTOR_OPERAND: [&str; 5] = [
    "containsAll",
    "greaterThan",
    "greaterThanOrEqual",
    "lessThan",
    "lessThanOrEqual",
];

/// Where a declaration reads the actor, by the path of the leaf reading it, as
/// [`DocumentPropertyReferenceTarget::leaves_with_paths`] names it: empty for a declaration
/// that is one leaf, `anyOf[1].allOf[0]` inside expressions.
#[derive(Debug, Default)]
pub(super) struct ActorReads {
    leaves: BTreeMap<String, LeafActorReads>,
}

/// Where one leaf reads the actor.
#[derive(Debug, Default)]
struct LeafActorReads {
    /// The `findBy` keys whose source is the actor.
    find_by_sources: BTreeSet<String>,
    /// The `findBy` functions reading the actor, by key, with the positions of the params.
    find_by_params: BTreeMap<String, BTreeSet<usize>>,
    /// The positions of the `chooseFirst.validWhen` function's params reading the actor.
    valid_when_params: BTreeSet<usize>,
    /// The referenced property of the `where` equality valued the actor.
    where_equality: Option<String>,
    /// The `where` keys whose `notEqual` bound is the actor.
    where_not_equal: BTreeSet<String>,
    /// The `where` keys whose `contains` bound is the actor.
    where_contains: BTreeSet<String>,
}

impl LeafActorReads {
    fn is_empty(&self) -> bool {
        self.find_by_sources.is_empty()
            && self.find_by_params.is_empty()
            && self.valid_when_params.is_empty()
            && self.where_equality.is_none()
            && self.where_not_equal.is_empty()
            && self.where_contains.is_empty()
    }
}

fn refused(message: String) -> DataContractError {
    DataContractError::InvalidContractStructure(message)
}

/// Whether `value` is the text `text`.
fn is_text(value: &Value, text: &str) -> bool {
    value.as_text() == Some(text)
}

/// The value under `key` of the map `entries`, to change it.
fn member_mut<'a>(entries: &'a mut [(Value, Value)], key: &str) -> Option<&'a mut Value> {
    entries
        .iter_mut()
        .find(|(name, _)| is_text(name, key))
        .map(|(_, value)| value)
}

/// Writes every param of the function `function` that is `"$actorId"` as `"$ownerId"`,
/// returning their positions.
fn function_params_read_as_writer(function: &mut Value) -> BTreeSet<usize> {
    let mut positions = BTreeSet::new();
    let Value::Map(entries) = function else {
        return positions;
    };
    let Some(Value::Array(params)) = member_mut(entries, "params") else {
        return positions;
    };
    for (position, param) in params.iter_mut().enumerate() {
        if is_text(param, ACTOR_ID) {
            *param = Value::Text(OWNER_ID.to_string());
            positions.insert(position);
        }
    }
    positions
}

/// `declaration` with every `"$actorId"` it reads as the writer written `"$ownerId"`, with
/// where it read each; `None` when it reads none, and the declaration is version 1's.
pub(super) fn actor_read_as_writer(
    declaration: &Value,
) -> Result<Option<(Value, ActorReads)>, DataContractError> {
    let mut rewritten = declaration.clone();
    let mut reads = ActorReads::default();
    rewrite_node(&mut rewritten, String::new(), &mut reads)?;
    Ok((!reads.leaves.is_empty()).then_some((rewritten, reads)))
}

/// One node of a declaration at `path`: an `anyOf` or `allOf`, whose operands are rewritten
/// in turn, or a leaf. What is not an object is left to version 1, which refuses it.
fn rewrite_node(
    node: &mut Value,
    path: String,
    reads: &mut ActorReads,
) -> Result<(), DataContractError> {
    let Value::Map(entries) = node else {
        return Ok(());
    };
    // The combinator version 1 reads, the first of those declared; anything beside it is
    // refused there
    let combinator = ReferenceCombinator::ALL.into_iter().find(|combinator| {
        entries
            .iter()
            .any(|(name, _)| is_text(name, combinator.wire_name()))
    });
    if let Some(combinator) = combinator {
        let name = combinator.wire_name();
        let Some(Value::Array(operands)) = member_mut(entries, name) else {
            return Ok(());
        };
        let separator = if path.is_empty() { "" } else { "." };
        for (index, operand) in operands.iter_mut().enumerate() {
            rewrite_node(operand, format!("{path}{separator}{name}[{index}]"), reads)?;
        }
        return Ok(());
    }
    let leaf = rewrite_leaf(entries)?;
    if !leaf.is_empty() {
        reads.leaves.insert(path, leaf);
    }
    Ok(())
}

/// One leaf, `entries` its keys: each `"$actorId"` read as the writer written `"$ownerId"`.
fn rewrite_leaf(entries: &mut [(Value, Value)]) -> Result<LeafActorReads, DataContractError> {
    let mut reads = LeafActorReads::default();
    if let Some(Value::Map(find_by)) = member_mut(entries, property_names::FIND_BY) {
        for (key, source) in find_by.iter_mut() {
            let key = key.as_text().unwrap_or_default().to_string();
            if is_text(source, ACTOR_ID) {
                *source = Value::Text(OWNER_ID.to_string());
                reads.find_by_sources.insert(key);
            } else if matches!(source, Value::Map(_)) {
                let positions = function_params_read_as_writer(source);
                if !positions.is_empty() {
                    reads.find_by_params.insert(key, positions);
                }
            }
        }
    }
    if let Some(Value::Map(constraints)) = member_mut(entries, property_names::CONSTRAINTS) {
        if let Some(Value::Map(choose_first)) =
            member_mut(constraints, property_names::CHOOSE_FIRST)
        {
            if let Some(Value::Map(valid_when)) = member_mut(choose_first, "validWhen") {
                for (_, function) in valid_when.iter_mut() {
                    reads
                        .valid_when_params
                        .extend(function_params_read_as_writer(function));
                }
            }
        }
    }
    if let Some(Value::Map(where_entries)) = member_mut(entries, property_names::WHERE) {
        let names_the_owner_as_writer = where_entries
            .iter()
            .any(|(_, value)| is_text(value, OWNER_ID));
        for (key, value) in where_entries.iter_mut() {
            let key = key.as_text().unwrap_or_default().to_string();
            if is_text(value, ACTOR_ID) {
                if let Some(first) = &reads.where_equality {
                    return Err(refused(format!(
                        "refersTo where \"{first}\" and \"{key}\" both compare the found \
                         document with \"{ACTOR_ID}\", which names the writer twice: compare the \
                         writer once"
                    )));
                }
                if names_the_owner_as_writer {
                    return Err(refused(format!(
                        "refersTo where \"{key}\" compares the found document with \
                         \"{ACTOR_ID}\" beside an equality with \"{OWNER_ID}\", which names \
                         the writer twice: compare the writer once"
                    )));
                }
                *value = Value::Text(OWNER_ID.to_string());
                reads.where_equality = Some(key);
                continue;
            }
            let Value::Map(condition) = value else {
                continue;
            };
            for (keyword, operand) in condition.iter_mut() {
                let keyword = keyword.as_text().unwrap_or_default();
                if !is_text(operand, ACTOR_ID) {
                    continue;
                }
                match keyword {
                    "notEqual" => {
                        *operand = Value::Text(OWNER_ID.to_string());
                        reads.where_not_equal.insert(key.clone());
                    }
                    "contains" => {
                        *operand = Value::Text(OWNER_ID.to_string());
                        reads.where_contains.insert(key.clone());
                    }
                    keyword if NO_ACTOR_OPERAND.contains(&keyword) => {
                        return Err(refused(format!(
                            "refersTo where \"{key}\" takes {keyword} of \"{ACTOR_ID}\", one \
                             identifier: a containsAll reads a typed array, and no ordering \
                             compares an identity"
                        )));
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(reads)
}

impl ActorReads {
    /// `target`, version 1's reading of the rewritten declaration, with the actor in every
    /// place the declaration named it. Every leaf the declaration named the actor in must be a
    /// leaf of `target` at the same path: one left unvisited would keep the writer where the
    /// author wrote the actor, so it is refused, as a place version 1 reads no writer is.
    pub(super) fn restore(
        &self,
        target: DocumentPropertyReferenceTarget,
    ) -> Result<DocumentPropertyReferenceTarget, DataContractError> {
        let mut unvisited: BTreeSet<&str> = self.leaves.keys().map(String::as_str).collect();
        let restored = self.restore_at(target, String::new(), &mut unvisited)?;
        if unvisited.is_empty() {
            Ok(restored)
        } else {
            Err(no_writer_read())
        }
    }

    fn restore_at<'a>(
        &'a self,
        target: DocumentPropertyReferenceTarget,
        path: String,
        unvisited: &mut BTreeSet<&'a str>,
    ) -> Result<DocumentPropertyReferenceTarget, DataContractError> {
        let Some((combinator, operands)) = target.combinator() else {
            return match self.leaves.get_key_value(&path) {
                Some((recorded, reads)) => {
                    unvisited.remove(recorded.as_str());
                    reads.restore(target)
                }
                None => Ok(target),
            };
        };
        let name = combinator.wire_name();
        let separator = if path.is_empty() { "" } else { "." };
        let operands = operands
            .operands()
            .iter()
            .enumerate()
            .map(|(index, operand)| {
                self.restore_at(
                    operand.clone(),
                    format!("{path}{separator}{name}[{index}]"),
                    unvisited,
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        let operands = ReferenceOperands::new(operands);
        Ok(match combinator {
            ReferenceCombinator::AnyOf => DocumentPropertyReferenceTarget::AnyOf(operands),
            ReferenceCombinator::AllOf => DocumentPropertyReferenceTarget::AllOf(operands),
        })
    }
}

impl LeafActorReads {
    /// `leaf` with the actor in every place this leaf named it.
    fn restore(
        &self,
        mut leaf: DocumentPropertyReferenceTarget,
    ) -> Result<DocumentPropertyReferenceTarget, DataContractError> {
        let (agreement, conditions, lookup) = match &mut leaf {
            DocumentPropertyReferenceTarget::PermanentDocument {
                property_agreement,
                where_conditions,
                ..
            }
            | DocumentPropertyReferenceTarget::DeletableDocument {
                property_agreement,
                where_conditions,
                ..
            }
            | DocumentPropertyReferenceTarget::ModeratedDocument {
                property_agreement,
                where_conditions,
                ..
            } => (property_agreement, where_conditions, None),
            DocumentPropertyReferenceTarget::PermanentDocumentLookup {
                property_agreement,
                where_conditions,
                lookup,
                ..
            }
            | DocumentPropertyReferenceTarget::DeletableDocumentLookup {
                property_agreement,
                where_conditions,
                lookup,
                ..
            } => (property_agreement, where_conditions, Some(lookup)),
            DocumentPropertyReferenceTarget::ListElement(list) => (
                &mut list.property_agreement,
                &mut list.where_conditions,
                None,
            ),
            _ => return Err(no_writer_read()),
        };
        if let Some(referenced) = &self.where_equality {
            if agreement.remove(OWNER_ID).as_ref() != Some(referenced) {
                return Err(no_writer_read());
            }
            agreement.insert(ACTOR_ID.to_string(), referenced.clone());
        }
        for key in &self.where_not_equal {
            match conditions.get_mut(key) {
                Some(WhereCondition::NotEqual(bound @ WhereNotEqualBound::Writer)) => {
                    *bound = WhereNotEqualBound::Actor
                }
                _ => return Err(no_writer_read()),
            }
        }
        for key in &self.where_contains {
            match conditions.get_mut(key) {
                Some(WhereCondition::Contains(bound @ WhereContainsBound::Writer)) => {
                    *bound = WhereContainsBound::Actor
                }
                _ => return Err(no_writer_read()),
            }
        }
        let reads_the_lookup = !self.find_by_sources.is_empty()
            || !self.find_by_params.is_empty()
            || !self.valid_when_params.is_empty();
        if reads_the_lookup {
            let Some(lookup) = lookup else {
                return Err(no_writer_read());
            };
            self.restore_lookup(lookup)?;
        }
        Ok(leaf)
    }

    fn restore_lookup(
        &self,
        lookup: &mut DocumentReferenceLookup,
    ) -> Result<(), DataContractError> {
        for key in &self.find_by_sources {
            match lookup.keys.get_mut(key) {
                Some(source @ LookupKeySource::OwnerId) => *source = LookupKeySource::ActorId,
                _ => return Err(no_writer_read()),
            }
        }
        for (key, positions) in &self.find_by_params {
            let Some(LookupKeySource::Hash(function)) = lookup.keys.get_mut(key) else {
                return Err(no_writer_read());
            };
            actor_params(&mut function.params, positions)?;
        }
        if !self.valid_when_params.is_empty() {
            let Some(choose_first) = &mut lookup.choose_first else {
                return Err(no_writer_read());
            };
            actor_params(&mut choose_first.valid_when.params, &self.valid_when_params)?;
        }
        Ok(())
    }
}

/// The params of a function at `positions`, each the writer, made the actor.
fn actor_params(
    params: &mut [LookupKeyParam],
    positions: &BTreeSet<usize>,
) -> Result<(), DataContractError> {
    for position in positions {
        match params.get_mut(*position) {
            Some(param @ LookupKeyParam::Writer) => *param = LookupKeyParam::Actor,
            _ => return Err(no_writer_read()),
        }
    }
    Ok(())
}

/// A place the declaration named the actor that version 1's reading holds no writer in: a
/// declaration of a shape that reads no writer there.
fn no_writer_read() -> DataContractError {
    refused(format!(
        "refersTo reads \"{ACTOR_ID}\" where the reference reads no writer: it names the \
         identity signing the transition only where \"{OWNER_ID}\" may name the writer"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_value::platform_value;

    /// A leaf the declaration named the actor in, missing from the reading it is restored into,
    /// is refused: the writer is never kept where the author wrote the actor.
    #[test]
    fn should_refuse_a_reading_missing_a_leaf_that_named_the_actor() {
        let declaration = platform_value!({
            "anyOf": [
                { "type": "identity" },
                {
                    "type": "permanentDocument",
                    "documentType": "member",
                    "where": { "invitedBy": ACTOR_ID }
                }
            ]
        });
        let (_, reads) = actor_read_as_writer(&declaration)
            .expect("the declaration rewrites")
            .expect("it reads the actor");
        // A reading with the expression's operands at other paths: here, one leaf
        let reading = DocumentPropertyReferenceTarget::PermanentDocument {
            contract_id: None,
            document_type_name: "member".to_string(),
            property_agreement: BTreeMap::from([(OWNER_ID.to_string(), "invitedBy".to_string())]),
            where_conditions: BTreeMap::new(),
        };
        let refusal = reads
            .restore(reading)
            .expect_err("expected the unvisited leaf to be refused");
        assert!(refusal.to_string().contains(ACTOR_ID), "{refusal}");
    }
}
