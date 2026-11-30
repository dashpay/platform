//! The shared roles of a contract (`config.roles`), as a document type naming one reads it.
//!
//! A role is declared in the grammar a document type's `ownerRefersTo` takes, limited to what
//! an identity can be found by: a `permanentDocument` or `deletableDocument` found by `findBy`
//! through a unique index, a `permanentDocument` with `inList`, or the by-id form roles alone
//! take (`findBy` exactly `{ "$id": p }`); or an `anyOf` or `allOf` of those. Any leaf may name
//! another contract (`contractId`).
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

use super::super::{
    apply_property_reference, dynamic_reference, parse_document_reference_type, parse_where,
    reference_combinator_of,
};
use super::{is_frozen, may_be_absent};
use crate::data_contract::document_type::permissions::{
    RoleDocumentById, RoleDocumentKind, RoleLeaf, RoleOperands, RoleTarget, ACTOR_ID,
};
use crate::data_contract::document_type::property::{
    is_transient, DocumentPropertyReferenceTarget, DocumentPropertyType, LookupKeySource,
    ReferenceCombinator, WhereBoundRead,
};
use crate::data_contract::document_type::property_constraints::SystemProperty;
use crate::data_contract::document_type::v2::DocumentTypeV2;
use crate::data_contract::document_type::{property_names, DocumentTypeRef};
use crate::data_contract::errors::DataContractError;
use crate::document::property_names::{CREATOR_ID, ID, OWNER_ID};
use crate::version::PlatformVersion;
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
const BY_ID_KEYS: [&str; 5] = [
    property_names::TYPE,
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

/// The role declared as `declaration`, read in the role grammar, without the declaring type:
/// what its leaves find, and how. The refusal is the rest of a message naming the role.
pub(super) fn parse_role_target(
    declaration: &Value,
    platform_version: &PlatformVersion,
) -> Result<RoleTarget, String> {
    let max_depth = usize::from(
        platform_version
            .system_limits
            .max_reference_expression_depth,
    );
    parse_role_node(declaration, "", 0, max_depth, platform_version)
}

/// The role `declaration` as the role grammar reads it, `None` for a declaration the grammar
/// refuses: what a contract update compares the roles it keeps by, so that the order of a
/// declaration's keys or the integer type of a value makes no difference, and what contract
/// create state validation reads the leaves naming another contract from.
pub fn parsed_role_declaration(
    declaration: &Value,
    platform_version: &PlatformVersion,
) -> Option<RoleTarget> {
    parse_role_target(declaration, platform_version).ok()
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
/// says), or a leaf. A combinator past `max_depth` is refused before any operand is read, so a
/// role nested deeper than the limit costs no deeper parse, and every walk over a parsed role
/// is as shallow as the limit.
fn parse_role_node(
    value: &Value,
    path: &str,
    depth: usize,
    max_depth: usize,
    platform_version: &PlatformVersion,
) -> Result<RoleTarget, String> {
    let Ok(map) = value.to_btree_ref_string_map() else {
        return Err(format!(
            "{} must be declared as an object, in the grammar ownerRefersTo takes",
            located(path)
        )
        .trim_start()
        .to_string());
    };
    let Some((combinator, operands_value)) = reference_combinator_of(&map) else {
        return parse_role_leaf(value, &map, path, platform_version);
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
        operands.push(parse_role_node(
            operand_value,
            &operand_path,
            depth,
            max_depth,
            platform_version,
        )?);
    }
    let operands = RoleOperands::new(operands);
    Ok(match combinator {
        ReferenceCombinator::AnyOf => RoleTarget::AnyOf(operands),
        ReferenceCombinator::AllOf => RoleTarget::AllOf(operands),
    })
}

/// One leaf of a role at `path`, declared as `value` (`map` its entries).
fn parse_role_leaf(
    value: &Value,
    map: &BTreeMap<String, &Value>,
    path: &str,
    platform_version: &PlatformVersion,
) -> Result<RoleTarget, String> {
    let at = located(path);
    // A leaf holds no anyOf or allOf, so this reads the leaf alone
    dynamic_reference::refuse_dynamic_target(Some(value), "in a role").map_err(|error| {
        format!("{at} {}", refusal_message(error))
            .trim_start()
            .to_string()
    })?;
    refuse_owner_values(map).map_err(|reason| format!("{at} {reason}").trim_start().to_string())?;
    let with_actor = with_actor_as_writer(value);
    let find_by = map
        .get(property_names::FIND_BY)
        .and_then(|find_by| find_by.to_btree_ref_string_map().ok());
    let by_id = !map.contains_key(property_names::IN_LIST)
        && find_by
            .as_ref()
            .is_some_and(|find_by| find_by.contains_key(ID));
    let leaf = if by_id {
        parse_by_id_leaf(&with_actor).map(RoleTarget::ById)
    } else {
        parse_lookup_leaf(&with_actor, platform_version).map(RoleTarget::Lookup)
    };
    leaf.map_err(|reason| format!("{at} {reason}").trim_start().to_string())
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
                    return Err(format!(
                        "computes findBy \"{key}\" with a function: a role is a lookup of the \
                         acting identity, not a commitment"
                    ));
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

/// A leaf in the grammar `ownerRefersTo` takes, read by the shipped parser.
fn parse_lookup_leaf(
    value: &Value,
    platform_version: &PlatformVersion,
) -> Result<DocumentPropertyReferenceTarget, String> {
    let inner_properties = BTreeMap::from([(property_names::REFERS_TO.to_string(), value)]);
    let target = match apply_property_reference(
        &inner_properties,
        DocumentPropertyType::Identifier,
        platform_version,
    )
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
    if let Some(refusal) = lookup_leaf_refusal(&target) {
        return Err(refusal);
    }
    Ok(target)
}

/// Why the leaf `target`, read by the shipped parser, is not one a role takes, `None` when it
/// is.
fn lookup_leaf_refusal(target: &DocumentPropertyReferenceTarget) -> Option<String> {
    match target {
        DocumentPropertyReferenceTarget::PermanentDocumentLookup { .. }
        | DocumentPropertyReferenceTarget::DeletableDocumentLookup { .. }
        | DocumentPropertyReferenceTarget::ListElement(_) => {}
        _ => {
            return Some(
                "is not one a role takes: a permanentDocument or deletableDocument found by \
                 findBy, a permanentDocument with inList, or a document found by id with \
                 findBy { \"$id\": property }"
                    .to_string(),
            )
        }
    }
    if let Some(lookup) = target
        .as_any_document_reference()
        .and_then(|declaration| declaration.lookup)
    {
        if lookup
            .keys
            .values()
            .any(|source| matches!(source, LookupKeySource::OwnerId | LookupKeySource::Hash(_)))
        {
            return Some(
                "finds by the document's owner or a function: a role is a lookup of the acting \
                 identity"
                    .to_string(),
            );
        }
        // One acted-on property bound to two keys finds nothing one key would not, and would
        // give the classifier two ways to close one leaf relative to that property, the answer
        // then depending on which it tries first
        let mut readers: BTreeMap<&str, &str> = BTreeMap::new();
        for (key, source) in &lookup.keys {
            if let LookupKeySource::Property(path) = source {
                if let Some(first) = readers.insert(path.as_str(), key.as_str()) {
                    return Some(format!(
                        "findBy reads \"{path}\" for both \"{first}\" and \"{key}\": a role \
                         reads each property of the acted-on document for one key at most"
                    ));
                }
            }
        }
        if lookup.consume || lookup.minimum_age_blocks.is_some() || lookup.choose_first.is_some() {
            return Some(
                "declares consume or constraints: a role only looks up what it finds".to_string(),
            );
        }
    }
    let leaf = RoleLeaf::Lookup(target);
    where_bound_refusal(leaf)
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
/// `{ "$id": "<property>" }` and a `where` naming the actor by exactly one equality.
fn parse_by_id_leaf(value: &Value) -> Result<RoleDocumentById, String> {
    let map = value
        .to_btree_ref_string_map()
        .map_err(|error| error.to_string())?;
    if let Some(key) = map.keys().find(|key| !BY_ID_KEYS.contains(&key.as_str())) {
        return Err(format!(
            "finds a document by id and declares \"{key}\": a by-id leaf declares only type, \
             contractId, documentType, findBy and where"
        ));
    }
    let kind = match map
        .get(property_names::TYPE)
        .and_then(|reference_type| reference_type.as_text())
    {
        Some("permanentDocument") => RoleDocumentKind::Permanent,
        Some("deletableDocument") => RoleDocumentKind::Deletable,
        _ => {
            return Err(
                "finds a document by id, which only a permanentDocument or deletableDocument \
                 leaf does"
                    .to_string(),
            )
        }
    };
    let reference_type = map
        .get(property_names::TYPE)
        .and_then(|reference_type| reference_type.as_text())
        .unwrap_or_default();
    let (contract_id, document_type_name) =
        parse_document_reference_type(&map, reference_type).map_err(refusal_message)?;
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
    let leaf = RoleDocumentById {
        kind,
        contract_id,
        document_type_name,
        id_property,
        property_agreement,
        where_conditions,
    };
    if !RoleLeaf::ById(&leaf).names_the_actor_by_equality() {
        return Err(format!(
            "finds a document by id, which names no actor by itself: its where must hold \
             exactly one equality valued \"{ACTOR_ID}\" ({{ \"$ownerId\": \"{ACTOR_ID}\" }}, \
             {{ \"$creatorId\": \"{ACTOR_ID}\" }} or an identifier property)"
        ));
    }
    if let Some(refusal) = where_bound_refusal(RoleLeaf::ById(&leaf)) {
        return Err(refusal);
    }
    Ok(leaf)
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

/// The role `role`, declared as `declaration`, as the document type `declaring`, named
/// `type_name`, reads it: its target ([`parse_role_target`]); every value it reads of the
/// acted-on document a stored (not transient), required single value of the type, frozen once
/// written and not under a field the type's moderators change; the id property of a by-id leaf an identifier;
/// a creation time a `where` bounds by one the type records.
pub(super) fn parse_role(
    declaring: &DocumentTypeV2,
    type_name: &str,
    role: &str,
    declaration: &Value,
    platform_version: &PlatformVersion,
) -> Result<RoleTarget, DataContractError> {
    let error = |message: String| {
        DataContractError::InvalidContractStructure(format!(
            "document type \"{type_name}\" names the role \"@{role}\", which {message}"
        ))
    };
    let target = parse_role_target(declaration, platform_version).map_err(error)?;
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
    Ok(target)
}
