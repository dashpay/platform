//! The shared roles of a contract (`config.roles`), as a document type naming one reads it.
//!
//! A role is declared in the grammar a document type's `ownerRefersTo` takes, limited to what
//! an identity can be found by, and without its `type`: a leaf names only the document it finds
//! (`documentType`, an optional `contractId`, `findBy`, `where`, `inList`). It is a document
//! found by `findBy` through a unique index, the element of a list (`inList`), or found by the
//! by-id form roles alone take (`findBy` exactly `{ "$id": p }`); or an `anyOf` or `allOf` of
//! those. Which kind the found document is, permanent or deletable, is its type's own, read at
//! registration ([`role_source_error`](super::contract::role_source_error)); a type whose
//! documents leave state only through a moderator's recorded removal is none a role finds.
//!
//! **The actor.** In `findBy`, `"."` names the acting identity; in `where`, the value
//! `"$actorId"` does: an equality keyed by `$ownerId`, `$creatorId` or an identifier property of
//! the found document (a writer gate, at most one), or the bound of a `notEqual` or a
//! `contains`. A by-id leaf has no `"."`, so its `where` must name the actor by exactly one such
//! equality. A role keyed on the document's owner would admit any writer whenever the owner is
//! a member, so `"$ownerId"` and `"$creatorId"` are refused as values everywhere in a role: as a
//! `findBy` source, as a `findBy` function param and as a `where` value. As the referenced side
//! they stay: a `findBy` key read as `"."` (`{ "$ownerId": "." }`) and a `where` key compared
//! with the actor (`{ "$ownerId": "$actorId" }`), each reading the found document's own owner
//! or creator. `"$actorId"` is no `findBy` source. A role is a lookup, so it neither consumes nor
//! ages what it finds, and holds no function, which would make it a commitment. A `where` may
//! bound a value by a system time of the acted-on document only through its creation times,
//! which never change; any other changes with every write.
//!
//! Every value a role reads of the acted-on document (a `findBy` source, a `where` value or
//! bound, the id property of a by-id leaf, the `$id` of an `inList`'s document) must be required,
//! frozen once written and not under a field its moderators change: the role reads the stored
//! document after a create, and a grantee must not be able to repoint it in one write and qualify
//! in the next.
//!
//! **Read, then judged.** A declaration is read without the protocol version
//! ([`read_role_declaration`]), as a role's JSON and platform value forms are, refusing what has
//! no place in the grammar. Registration judges the role read ([`role_target_refusal`]), with
//! each document type naming it ([`parse_role`]), and under full validation holds it to the
//! version's limits on a reference expression.

use super::super::{
    apply_property_reference_v0, dynamic_reference, parse_document_reference_type, parse_where,
    reference_combinator_of,
};
use super::{is_frozen, may_be_absent};
use crate::data_contract::document_type::permissions::{
    find_by_function_refusal, RoleDocumentById, RoleLeaf, RoleOperands, RoleTarget, ACTOR_ID,
    CONSUMES_OR_CONSTRAINS, MAX_ROLE_EXPRESSION_DECODE_DEPTH, NOT_A_ROLE_LEAF,
};
use crate::data_contract::document_type::property::{
    is_transient, DocumentPropertyReferenceTarget, DocumentPropertyType, LookupKeySource,
    ReferenceCombinator, WhereBoundRead, WhereCondition, WhereLiteral, WhereNotEqualBound,
    WhereOrderingBound,
};
use crate::data_contract::document_type::property_constraints::SystemProperty;
use crate::data_contract::document_type::v2::DocumentTypeV2;
use crate::data_contract::document_type::{property_names, DocumentTypeRef};
use crate::data_contract::errors::DataContractError;
use crate::document::property_names::{CREATOR_ID, ID, OWNER_ID};
use platform_value::Value;
use std::collections::BTreeMap;

/// The message of a refusal of the reference grammar, without the prefix naming its kind.
fn refusal_message(error: DataContractError) -> String {
    match error {
        DataContractError::InvalidContractStructure(message) => message,
        error => error.to_string(),
    }
}

/// The longest role name.
const MAX_ROLE_NAME_LENGTH: usize = 64;

/// The keys a by-id role leaf may declare.
const BY_ID_KEYS: [&str; 4] = [
    property_names::CONTRACT_ID,
    property_names::DOCUMENT_TYPE,
    property_names::FIND_BY,
    property_names::WHERE,
];

/// The `where` keywords whose bound may be a value of the referring side.
const WHERE_VALUE_BOUNDS: [&str; 2] = ["notEqual", "contains"];

/// The `where` orderings, whose bound may be a system time of the acted-on document.
const WHERE_ORDERINGS: [&str; 4] = [
    "greaterThan",
    "greaterThanOrEqual",
    "lessThan",
    "lessThanOrEqual",
];

/// Whether `name` can name a role: a letter, then up to 63 letters, digits, underscores or
/// hyphens.
pub(super) fn is_role_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    let starts_with_letter = bytes.next().is_some_and(|byte| byte.is_ascii_alphabetic());
    starts_with_letter
        && name.len() <= MAX_ROLE_NAME_LENGTH
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// Whether `property` is a time or height of the acted-on document a role's `where` may bound a
/// value by: one of its creation, which never changes.
fn is_creation_time(property: SystemProperty) -> bool {
    matches!(
        property,
        SystemProperty::CreatedAt
            | SystemProperty::CreatedAtBlockHeight
            | SystemProperty::CreatedAtCoreBlockHeight
    )
}

/// The role `declaration` as the role grammar reads it, whatever the protocol version: the
/// form a role's JSON and platform value take, read back ([`RoleTarget`]'s `Deserialize`). It
/// refuses what has no place in the grammar (see the module documentation): a declaration of
/// another shape, a leaf of a kind no role takes, the document's owner as a value, a lookup
/// that consumes or constrains, an integer literal JSON cannot write ([`wide_integer_refusal`])
/// or one read as a float of magnitude 2^52 or more ([`rounded_number_refusal`]),
/// an `anyOf` or `allOf` of fewer than two operands or directly
/// inside the same combinator, and one nested deeper than
/// [`MAX_ROLE_EXPRESSION_DECODE_DEPTH`], the bound a role read back from bytes is held to. What
/// a protocol version limits and what makes a role one a contract may register is judged at
/// registration ([`role_target_refusal`]). The refusal is the rest of a message naming the
/// role.
pub fn read_role_declaration(declaration: &Value) -> Result<RoleTarget, String> {
    read_role_node(declaration, "", 0)
}

/// Why `target`, a role as a contract's config holds it, is not one the contract registers,
/// `None` when it is: held in a form its own declaration does not read back as
/// ([`RoleTarget::to_declaration`] then [`read_role_declaration`]), which only a role decoded
/// from bytes can be; a lookup reading one property of the acted-on document for two keys; a
/// by-id leaf naming no actor; a `where` bounding by a system time that changes with every
/// write. None of it depends on the protocol version, so it holds whenever a type naming the
/// role is parsed; the version's limit on nesting is judged under full validation only, with
/// the contract's other reference limits, and a role read back is held to
/// [`MAX_ROLE_EXPRESSION_DECODE_DEPTH`]. The refusal is the rest of a message naming the role.
pub(in crate::data_contract) fn role_target_refusal(target: &RoleTarget) -> Option<String> {
    match target
        .to_declaration()
        .and_then(|declaration| read_role_declaration(&declaration))
    {
        Err(refusal) => return Some(refusal),
        Ok(read) if read != *target => {
            return Some(
                "is held in a form its declaration does not read back as: a role is what the \
                 role grammar reads"
                    .to_string(),
            )
        }
        Ok(_) => {}
    }
    target
        .leaves_with_paths()
        .into_iter()
        .find_map(|(leaf_path, leaf)| {
            leaf_refusal(leaf).map(|refusal| {
                format!("{} {refusal}", located(&leaf_path))
                    .trim_start()
                    .to_string()
            })
        })
}

/// Why `leaf`, read in the role grammar, is not one a contract registers, `None` when it is.
fn leaf_refusal(leaf: RoleLeaf) -> Option<String> {
    match leaf {
        RoleLeaf::Lookup(target) => {
            if let Some(lookup) = target
                .as_any_document_reference()
                .and_then(|declaration| declaration.lookup)
            {
                // One acted-on property bound to two keys finds nothing one key would not, and
                // would give the classifier two ways to close one leaf relative to that
                // property, the answer then depending on which it tries first
                let mut readers: BTreeMap<&str, &str> = BTreeMap::new();
                for (key, source) in &lookup.keys {
                    if let LookupKeySource::Property(path) = source {
                        if let Some(first) = readers.insert(path.as_str(), key.as_str()) {
                            return Some(format!(
                                "findBy reads \"{path}\" for both \"{first}\" and \"{key}\": a \
                                 role reads each property of the acted-on document for one key \
                                 at most"
                            ));
                        }
                    }
                }
            }
        }
        RoleLeaf::ById(_) => {
            if !leaf.names_the_actor_by_equality() {
                return Some(format!(
                    "finds a document by id, which names no actor by itself: its where must \
                     hold exactly one equality valued \"{ACTOR_ID}\" ({{ \"$ownerId\": \
                     \"{ACTOR_ID}\" }}, {{ \"$creatorId\": \"{ACTOR_ID}\" }} or an identifier \
                     property)"
                ));
            }
        }
    }
    where_bound_refusal(leaf)
}

/// Where `path` sits, for a message: empty at the top, ` at <path>` below it.
fn located(path: &str) -> String {
    if path.is_empty() {
        String::new()
    } else {
        format!(" at {path}")
    }
}

/// One node of a role at `path`, inside `depth` combinators: an `anyOf` or `allOf` of two or
/// more operands, none of them directly the same combinator (which says what one flat list
/// says), or a leaf. A combinator past [`MAX_ROLE_EXPRESSION_DECODE_DEPTH`] is refused before
/// any operand is read, so a role nested deeper costs no deeper read, and every walk over a
/// read role is as shallow as the bound.
fn read_role_node(value: &Value, path: &str, depth: usize) -> Result<RoleTarget, String> {
    let max_depth = MAX_ROLE_EXPRESSION_DECODE_DEPTH;
    let Ok(map) = value.to_btree_ref_string_map() else {
        return Err(format!(
            "{} must be declared as an object, in the grammar ownerRefersTo takes",
            located(path)
        )
        .trim_start()
        .to_string());
    };
    let Some((combinator, operands_value)) = reference_combinator_of(&map) else {
        return read_role_leaf(value, &map, path);
    };
    let depth = depth + 1;
    if depth > max_depth {
        return Err(format!(
            "declares a reference expression nested {depth} deep, above the maximum of \
             {max_depth}"
        ));
    }
    let name = combinator.wire_name();
    let here = if path.is_empty() {
        name.to_string()
    } else {
        format!("{path}.{name}")
    };
    if map.len() != 1 {
        return Err(format!(
            "at {here} declares nothing beside {name}: every other key belongs to one of its \
             operands"
        ));
    }
    let Some(operand_values) = operands_value.as_array() else {
        return Err(format!("at {here} must be a list of operands"));
    };
    if operand_values.len() < 2 {
        return Err(format!(
            "at {here} must list at least two operands: a single one is declared on its own"
        ));
    }
    let mut operands = Vec::with_capacity(operand_values.len());
    for (index, operand_value) in operand_values.iter().enumerate() {
        let operand_path = format!("{here}[{index}]");
        if let Ok(operand_map) = operand_value.to_btree_ref_string_map() {
            if reference_combinator_of(&operand_map).is_some_and(|(inner, _)| inner == combinator) {
                return Err(format!(
                    "at {operand_path} is an {name} directly inside an {name}, which says what \
                     one flat list says: list its operands in the outer {name}"
                ));
            }
        }
        operands.push(read_role_node(operand_value, &operand_path, depth)?);
    }
    let operands = RoleOperands::new(operands);
    Ok(match combinator {
        ReferenceCombinator::AnyOf => RoleTarget::AnyOf(operands),
        ReferenceCombinator::AllOf => RoleTarget::AllOf(operands),
    })
}

/// One leaf of a role at `path`, declared as `value` (`map` its entries).
fn read_role_leaf(
    value: &Value,
    map: &BTreeMap<String, &Value>,
    path: &str,
) -> Result<RoleTarget, String> {
    let at = located(path);
    if map.contains_key(property_names::TYPE) {
        return Err(format!(
            "{at} declares \"type\": a role leaf names only the document it finds \
             (documentType, contractId, findBy, where, inList), and registration reads which kind \
             it is from its type"
        )
        .trim_start()
        .to_string());
    }
    // A leaf holds no anyOf or allOf, so this reads the leaf alone
    dynamic_reference::refuse_dynamic_target(Some(value), "in a role").map_err(|error| {
        format!("{at} {}", refusal_message(error))
            .trim_start()
            .to_string()
    })?;
    refuse_owner_values(map).map_err(|reason| format!("{at} {reason}").trim_start().to_string())?;
    if let Some(reason) = rounded_number_refusal(map) {
        return Err(format!("{at} {reason}").trim_start().to_string());
    }
    let with_actor = with_actor_as_writer(value);
    let find_by = map
        .get(property_names::FIND_BY)
        .and_then(|find_by| find_by.to_btree_ref_string_map().ok());
    let by_id = !map.contains_key(property_names::IN_LIST)
        && find_by
            .as_ref()
            .is_some_and(|find_by| find_by.contains_key(ID));
    let leaf = if by_id {
        read_by_id_leaf(&with_actor).map(RoleTarget::ById)
    } else {
        read_lookup_leaf(&with_actor).map(RoleTarget::Lookup)
    }
    .and_then(|leaf| match wide_integer_refusal(&leaf) {
        Some(refusal) => Err(refusal),
        None => Ok(leaf),
    });
    leaf.map_err(|reason| format!("{at} {reason}").trim_start().to_string())
}

/// 2^52: from it on a float's step is 1 or more, so a float read one step off the number
/// written is still a whole number; below it, a whole number one step off is not one.
const EXACT_FLOAT_INTEGERS: f64 = 4_503_599_627_370_496.0;

/// Why the `where` of the leaf `map` compares with a number read as a float of magnitude 2^52
/// or more, `None` when it does not. JSON reads an integer past 64 bits, or one written with an
/// exponent or a fraction, as a float: rounded (`i64::MIN - 1` reads as `i64::MIN`,
/// `9007199254740993e0` as 2^53), and by serde_json's default parse up to a step off
/// (`9007199254740991.0` reads as 9007199254740990). From 2^52 on such a float may be another
/// whole number than the one written, so a role takes none; below it, a step off is no whole
/// number, which the grammar refuses. An integer is written as one, within 64 bits. A float a literal is read from sits in a
/// condition's bound, an element of its `in` or its `const`.
fn rounded_number_refusal(map: &BTreeMap<String, &Value>) -> Option<String> {
    let Some(Value::Map(entries)) = map.get(property_names::WHERE) else {
        return None;
    };
    let rounded = |value: &Value| match value {
        Value::Float(float) if float.abs() >= EXACT_FLOAT_INTEGERS => Some(*float),
        _ => None,
    };
    for (key, entry) in entries {
        let Value::Map(condition) = entry else {
            continue;
        };
        for (_, bound) in condition {
            let read_from: Vec<&Value> = match bound {
                Value::Array(items) => items.iter().collect(),
                Value::Map(inner) => inner.iter().map(|(_, value)| value).collect(),
                value => vec![value],
            };
            if let Some(float) = read_from.into_iter().find_map(rounded) {
                return Some(format!(
                    "compares where \"{}\" with {float}, read as a float of magnitude 2^52 or \
                     more, which may not be the integer written: write an integer as one, within \
                     64 bits",
                    key.as_text().unwrap_or_default()
                ));
            }
        }
    }
    None
}

/// Why `target`, a role, compares with an integer JSON cannot write, outside
/// `i64::MIN..=u64::MAX`, `None` when it does not. The shipped grammar reads any whole number of
/// 128 bits; a role holds only those its JSON writes back, so every role reads alike from JSON,
/// a platform value and bytes: the read of a declaration refuses one ([`read_role_leaf`]), and
/// so does every read of a contract, its stored bytes included. The refusal is the rest of a
/// message naming the role.
pub(crate) fn wide_integer_refusal(target: &RoleTarget) -> Option<String> {
    let json_writes =
        |integer: i128| u64::try_from(integer).is_ok() || i64::try_from(integer).is_ok();
    for (leaf_path, leaf) in target.leaves_with_paths() {
        for (referenced, condition) in leaf.where_conditions().into_iter().flatten() {
            let literals: Vec<i128> = match condition {
                WhereCondition::Constant(WhereLiteral::Integer(integer))
                | WhereCondition::NotEqual(WhereNotEqualBound::Constant(WhereLiteral::Integer(
                    integer,
                )))
                | WhereCondition::Ordering {
                    bound: WhereOrderingBound::Constant(integer),
                    ..
                } => vec![*integer],
                WhereCondition::In(literals) => literals
                    .iter()
                    .filter_map(|literal| match literal {
                        WhereLiteral::Integer(integer) => Some(*integer),
                        WhereLiteral::Boolean(_) | WhereLiteral::Text(_) => None,
                    })
                    .collect(),
                _ => Vec::new(),
            };
            if let Some(integer) = literals.into_iter().find(|integer| !json_writes(*integer)) {
                return Some(
                    format!(
                        "{} compares where \"{referenced}\" with {integer}, outside the \
                         integers JSON writes: a role compares integers from {} to {}",
                        located(&leaf_path),
                        i64::MIN,
                        u64::MAX
                    )
                    .trim_start()
                    .to_string(),
                );
            }
        }
    }
    None
}

/// Why the leaf `map` names the document's owner or creator as a value, or the actor where it
/// is no value: as a `findBy` source or function param, as a `where` value or bound; or names
/// them as a referenced-side key other than as the actor (`findBy { "$ownerId": "." }`, `where
/// { "$ownerId": "$actorId" }`).
fn refuse_owner_values(map: &BTreeMap<String, &Value>) -> Result<(), String> {
    let is_owner_value = |text: &str| matches!(text, OWNER_ID | CREATOR_ID);
    if let Some(Value::Map(find_by)) = map.get(property_names::FIND_BY) {
        for (key, source) in find_by {
            let key = key.as_text().unwrap_or_default();
            match source {
                Value::Text(source) if is_owner_value(source) => {
                    return Err(format!(
                        "takes findBy \"{key}\" from \"{source}\": a role finds the acting \
                         identity, \".\", and one keyed on the document's owner or creator would \
                         admit any writer whenever they are a member"
                    ))
                }
                Value::Text(source) if source == ACTOR_ID => {
                    return Err(format!(
                        "takes findBy \"{key}\" from \"{ACTOR_ID}\", which is no findBy source: \
                         \".\" names the acting identity there"
                    ))
                }
                Value::Text(source) if is_owner_value(key) && source != "." => {
                    return Err(format!(
                        "finds by the found document's \"{key}\" from \"{source}\": a role reads \
                         the found document's owner or creator only as the acting identity, \".\""
                    ))
                }
                Value::Map(function) => {
                    let reads_owner = function
                        .iter()
                        .find(|(name, _)| name.as_text() == Some("params"))
                        .and_then(|(_, params)| params.as_array())
                        .is_some_and(|params| {
                            params
                                .iter()
                                .any(|param| param.as_text().is_some_and(is_owner_value))
                        });
                    if reads_owner {
                        return Err(format!(
                            "computes findBy \"{key}\" from the document's owner or creator: a \
                             role keyed on them would admit any writer whenever they are a \
                             member"
                        ));
                    }
                    return Err(find_by_function_refusal(key));
                }
                _ => {}
            }
        }
    }
    if let Some(Value::Map(where_entries)) = map.get(property_names::WHERE) {
        let actor_equalities = where_entries
            .iter()
            .filter(|(_, entry)| entry.as_text() == Some(ACTOR_ID))
            .count();
        if actor_equalities > 1 {
            return Err(format!(
                "names the acting identity, \"{ACTOR_ID}\", by {actor_equalities} equalities: at \
                 most one may"
            ));
        }
        for (key, entry) in where_entries {
            let key = key.as_text().unwrap_or_default();
            match entry {
                Value::Text(referring) if is_owner_value(referring) => {
                    return Err(format!(
                        "compares where \"{key}\" with \"{referring}\", the document's owner or \
                         creator: in a role the acting identity is \"{ACTOR_ID}\", and one bound \
                         to the owner would admit any writer whenever the owner qualifies"
                    ))
                }
                Value::Text(referring) if is_owner_value(key) && referring != ACTOR_ID => {
                    return Err(format!(
                        "compares the found document's \"{key}\" with \"{referring}\": a role \
                         reads the found document's owner or creator only as the acting \
                         identity, \"{ACTOR_ID}\""
                    ))
                }
                Value::Map(condition) => {
                    if is_owner_value(key) {
                        return Err(format!(
                            "bounds the found document's \"{key}\" by a condition: a role reads \
                             the found document's owner or creator only as the acting identity, \
                             {{ \"{key}\": \"{ACTOR_ID}\" }}"
                        ));
                    }
                    for (keyword, bound) in condition {
                        let keyword = keyword.as_text().unwrap_or_default();
                        let Some(bound) = bound.as_text() else {
                            continue;
                        };
                        if WHERE_VALUE_BOUNDS.contains(&keyword) && is_owner_value(bound) {
                            return Err(format!(
                                "bounds where \"{key}\" by \"{bound}\", the document's owner or \
                                 creator: in a role the acting identity is \"{ACTOR_ID}\""
                            ));
                        }
                        if WHERE_ORDERINGS.contains(&keyword) && bound == ACTOR_ID {
                            return Err(format!(
                                "orders where \"{key}\" by \"{ACTOR_ID}\", an identity, which no \
                                 ordering compares"
                            ));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// The leaf `value` with every `"$actorId"` value of its `where` moved into the slot the shipped
/// grammar keeps for the writer, `"$ownerId"`: an equality's value and the bound of a `notEqual`
/// or a `contains` (see [`RoleTarget`]'s module documentation).
fn with_actor_as_writer(value: &Value) -> Value {
    let actor = |value: &Value| value.as_text() == Some(ACTOR_ID);
    let mut value = value.clone();
    let Value::Map(entries) = &mut value else {
        return value;
    };
    for (key, entry) in entries.iter_mut() {
        if key.as_text() != Some(property_names::WHERE) {
            continue;
        }
        let Value::Map(where_entries) = entry else {
            continue;
        };
        for (_, where_value) in where_entries.iter_mut() {
            if actor(where_value) {
                *where_value = Value::Text(OWNER_ID.to_string());
                continue;
            }
            if let Value::Map(condition) = where_value {
                for (keyword, bound) in condition.iter_mut() {
                    let keyword = keyword.as_text().unwrap_or_default();
                    if WHERE_VALUE_BOUNDS.contains(&keyword) && actor(bound) {
                        *bound = Value::Text(OWNER_ID.to_string());
                    }
                }
            }
        }
    }
    value
}

/// A leaf in the grammar `ownerRefersTo` takes, read by the shipped parser of every protocol
/// version (version 0: a role leaf names no target the referring document picks, which the
/// later version adds and [`read_role_leaf`] refuses first).
fn read_lookup_leaf(value: &Value) -> Result<DocumentPropertyReferenceTarget, String> {
    // The shipped parser reads a leaf of a named kind, and a role's names none: it is read as
    // the reference that promises nothing about its document leaving state, a
    // `deletableDocument`, and one with `inList`, which only a `permanentDocument` takes, as
    // that. Registration admits the found type by its own kind
    let reference_type = if value
        .to_btree_ref_string_map()
        .is_ok_and(|map| map.contains_key(property_names::IN_LIST))
    {
        "permanentDocument"
    } else {
        "deletableDocument"
    };
    let mut value = value.clone();
    if let Value::Map(entries) = &mut value {
        entries.push((
            Value::Text(property_names::TYPE.to_string()),
            Value::Text(reference_type.to_string()),
        ));
    }
    let inner_properties = BTreeMap::from([(property_names::REFERS_TO.to_string(), &value)]);
    let target =
        match apply_property_reference_v0(&inner_properties, DocumentPropertyType::Identifier)
            .map_err(refusal_message)?
        {
            DocumentPropertyType::IdentifierWithReference(target) => target,
            _ => {
                return Err(
                    "must declare what the acting identity is found by, in the grammar \
                 ownerRefersTo takes"
                        .to_string(),
                )
            }
        };
    match target {
        DocumentPropertyReferenceTarget::PermanentDocumentLookup { .. }
        | DocumentPropertyReferenceTarget::DeletableDocumentLookup { .. }
        | DocumentPropertyReferenceTarget::ListElement(_) => {}
        _ => return Err(NOT_A_ROLE_LEAF.to_string()),
    }
    let lookup = target
        .as_any_document_reference()
        .and_then(|declaration| declaration.lookup);
    if lookup.is_some_and(|lookup| {
        lookup.consume || lookup.minimum_age_blocks.is_some() || lookup.choose_first.is_some()
    }) {
        return Err(CONSUMES_OR_CONSTRAINS.to_string());
    }
    Ok(target)
}

/// Why the `where` of `leaf` bounds a value by a system time that changes, `None` when it
/// does not.
fn where_bound_refusal(leaf: RoleLeaf) -> Option<String> {
    for (referenced, condition) in leaf.where_conditions().into_iter().flatten() {
        if let Some(WhereBoundRead::System(property)) = condition.bound_read() {
            if !is_creation_time(property) {
                return Some(format!(
                    "bounds where \"{referenced}\" by {}, which changes with every write: a \
                     role bounds by a time of the acted-on document only through $createdAt, \
                     $createdAtBlockHeight or $createdAtCoreBlockHeight",
                    property.name()
                ));
            }
        }
    }
    None
}

/// A by-id leaf: `type`, `documentType`, an optional `contractId`, `findBy` exactly
/// `{ "$id": "<property>" }` and a `where`, which registration holds to naming the actor by
/// exactly one equality ([`leaf_refusal`]).
fn read_by_id_leaf(value: &Value) -> Result<RoleDocumentById, String> {
    let map = value
        .to_btree_ref_string_map()
        .map_err(|error| error.to_string())?;
    if let Some(key) = map.keys().find(|key| !BY_ID_KEYS.contains(&key.as_str())) {
        return Err(format!(
            "finds a document by id and declares \"{key}\": a by-id leaf declares only \
             contractId, documentType, findBy and where"
        ));
    }
    let (contract_id, document_type_name) =
        parse_document_reference_type(&map, "a by-id role leaf").map_err(refusal_message)?;
    let id_property = map
        .get(property_names::FIND_BY)
        .and_then(|find_by| find_by.to_btree_ref_string_map().ok())
        .filter(|find_by| find_by.len() == 1)
        .and_then(|find_by| find_by.get(ID).and_then(|source| source.as_text()))
        .filter(|source| !source.is_empty() && !source.starts_with('$') && *source != ".")
        .ok_or_else(|| {
            "finds a document by id, but its findBy must be exactly { \"$id\": property }, the \
             property of the acted-on document holding the id"
                .to_string()
        })?
        .to_string();
    let (property_agreement, where_conditions) =
        parse_where(&map, "a by-id role leaf").map_err(refusal_message)?;
    Ok(RoleDocumentById {
        contract_id,
        document_type_name,
        id_property,
        property_agreement,
        where_conditions,
    })
}

/// The values `leaf` reads of the acted-on document, as property paths: its `findBy` sources,
/// the referring side of its `where` equalities and its `where` bounds, the id property of a
/// by-id leaf and the `$id` source of an `inList`. The actor is no value of the document.
fn document_reads<'a>(leaf: RoleLeaf<'a>) -> Vec<&'a str> {
    let mut reads = Vec::new();
    match leaf {
        RoleLeaf::Lookup(target) => {
            if let Some(lookup) = target
                .as_any_document_reference()
                .and_then(|declaration| declaration.lookup)
            {
                reads.extend(lookup.referring_properties());
            }
        }
        RoleLeaf::ById(by_id) => reads.push(by_id.id_property.as_str()),
    }
    if let Some(pairs) = leaf.property_agreement() {
        reads.extend(
            pairs
                .keys()
                .map(String::as_str)
                .filter(|referring| *referring != OWNER_ID),
        );
    }
    if let Some(conditions) = leaf.where_conditions() {
        reads.extend(
            conditions
                .values()
                .filter_map(|condition| match condition.bound_read() {
                    Some(WhereBoundRead::Property(path)) => Some(path),
                    _ => None,
                }),
        );
    }
    reads
}

/// The role `role`, `target` as the config holds it, as the document type `declaring`, named
/// `type_name`, reads it: a role registration takes ([`role_target_refusal`]); every value it
/// reads of the acted-on document a stored (not transient), required single value of the type,
/// frozen once written and not under a field the type's moderators change; the id property of a
/// by-id leaf an identifier; a creation time a `where` bounds by one the type records.
pub(super) fn parse_role(
    declaring: &DocumentTypeV2,
    type_name: &str,
    role: &str,
    target: &RoleTarget,
) -> Result<RoleTarget, DataContractError> {
    let error = |message: String| {
        DataContractError::InvalidContractStructure(format!(
            "document type \"{type_name}\" names the role \"@{role}\", which {message}"
        ))
    };
    if let Some(refusal) = role_target_refusal(target) {
        return Err(error(refusal));
    }
    let declaring_ref = DocumentTypeRef::V2(declaring);
    for (leaf_path, leaf) in target.leaves_with_paths() {
        let at = located(&leaf_path);
        let refuse = |message: String| error(format!("{at} {message}").trim_start().to_string());
        match leaf {
            RoleLeaf::Lookup(lookup_target) => {
                if let Some(list) = lookup_target.as_list_element_reference() {
                    if let Some(reason) = list.referring_side_error(declaring_ref) {
                        return Err(refuse(format!("inList: {reason}")));
                    }
                } else if let Some(lookup) = lookup_target
                    .as_any_document_reference()
                    .and_then(|declaration| declaration.lookup)
                {
                    if let Some(reason) = lookup.referring_side_error(declaring_ref, ACTOR_ID) {
                        return Err(refuse(format!("findBy: {reason}")));
                    }
                }
            }
            RoleLeaf::ById(by_id) => {
                let identifier = declaring
                    .flattened_properties
                    .get(&by_id.id_property)
                    .is_some_and(|property| property.property_type.is_identifier());
                if !identifier {
                    return Err(refuse(format!(
                        "finds a document by the id \"{}\" holds, which is no identifier \
                         property of the type",
                        by_id.id_property
                    )));
                }
            }
        }
        for (_, condition) in leaf.where_conditions().into_iter().flatten() {
            if let Some(WhereBoundRead::System(property)) = condition.bound_read() {
                if !declaring.required_fields.contains(property.name()) {
                    return Err(refuse(format!(
                        "bounds a where entry by {}, which the type does not record: list it \
                         in required",
                        property.name()
                    )));
                }
            }
        }
        for path in document_reads(leaf) {
            if !declaring.flattened_properties.contains_key(path) {
                return Err(refuse(format!(
                    "reads \"{path}\", which is no property of the type"
                )));
            }
            if is_transient(declaring_ref, path) {
                return Err(refuse(format!(
                    "reads \"{path}\", which is transient, or inside a transient object: a \
                     stored document never holds it, so the role would read it absent on every \
                     action but the create"
                )));
            }
            if may_be_absent(declaring, path) {
                return Err(refuse(format!(
                    "reads \"{path}\", which the type does not require, with every object \
                     around it: the role reads it of every document it judges"
                )));
            }
            if !is_frozen(declaring, path) {
                return Err(refuse(format!(
                    "reads \"{path}\", which the type's documents may change: a value a role \
                     reads of the document must be frozen once written (immutable without a \
                     condition), or a grantee could repoint the role"
                )));
            }
            let top_level = path.split('.').next().unwrap_or(path);
            if declaring.moderator_changeable_fields.contains(top_level) {
                return Err(refuse(format!(
                    "reads \"{path}\", which sits under \"{top_level}\", a field the type's \
                     moderators change: no role reads a moderator's field"
                )));
            }
        }
    }
    Ok(target.clone())
}
