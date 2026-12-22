//! The judgments of a role leaf against the type it finds its document in, which need no
//! type naming the role: shared by the contract-wide checks of `validate_permissions` 0, for a
//! leaf of the contract itself, and by Drive ABCI's contract reference validation, for a leaf
//! naming another contract's type.

use super::facts::{changes_hands, source_is_frozen, system_value_is_frozen};
use crate::data_contract::document_type::accessors::{
    DocumentTypeV0Getters, DocumentTypeV2Getters,
};
use crate::data_contract::document_type::class_methods::try_from_schema::where_condition_literal_error;
use crate::data_contract::document_type::permissions::{RoleLeaf, ACTOR_ID};
use crate::data_contract::document_type::property::{
    is_referenced_system_agreement_property, is_transient, typed_array_property,
    DocumentPropertyType, DocumentReferenceKind, LookupKeySource, WhereCondition,
    WhereContainsBound, WhereLiteralKind, WhereNotEqualBound,
};
use crate::data_contract::document_type::{ContractSchemaDefinitions, DocumentTypeRef};
use crate::data_contract::errors::DataContractError;
use crate::document::property_names::{CREATOR_ID, OWNER_ID};
use std::fmt;

/// A `where` entry of a role leaf that cannot hold on the side it reads of the found document:
/// the entry, the property of the found document it reads, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleWhereRefusal {
    pub entry: RoleWhereEntry,
    pub referenced: String,
    pub reason: String,
}

/// The `where` entry of a [`RoleWhereRefusal`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoleWhereEntry {
    /// An equality, by the value it compares the found document's property with, as the role
    /// writes it: a property of the acted-on document, or `$actorId`, the acting identity.
    Equality(String),
    /// Any other condition, as the role writes it: `$actorId` for the acting identity.
    Condition(String),
}

impl RoleWhereEntry {
    /// The referring side as a structured error names it: the property, or `$actorId`, an
    /// equality compares with, or the condition as written.
    pub fn referring(&self) -> &str {
        match self {
            RoleWhereEntry::Equality(referring) | RoleWhereEntry::Condition(referring) => referring,
        }
    }
}

impl fmt::Display for RoleWhereEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RoleWhereEntry::Equality(referring) => write!(f, "\"{referring}\""),
            RoleWhereEntry::Condition(condition) => write!(f, "{condition}"),
        }
    }
}

/// Why a `where` entry of the role leaf `leaf` cannot hold on the side it reads of `source`, the
/// type the leaf finds its document in (whose documents record a creator id when
/// `source_records_creator_id`, and whose contract's `$defs` are `source_definitions`), `None`
/// when every entry can. What it judges needs no type naming the role, which may come later:
/// each entry reads a property the type defines and stores, or `$ownerId`, `$creatorId` (one
/// it records) or `$id`; an equality reads no object, and a typed array only of elements a
/// `where` entry compares; a `contains` or `containsAll` reads such a typed array; any other
/// entry reads a single value, a literal is one it can hold, and an ordering compares integers.
/// Shared by the leaves of this contract, judged with full validation, and those of another,
/// judged against that contract's stored state at registration.
pub fn role_where_referenced_side_error(
    leaf: RoleLeaf,
    source: DocumentTypeRef,
    source_records_creator_id: bool,
    source_definitions: ContractSchemaDefinitions,
) -> Result<Option<RoleWhereRefusal>, DataContractError> {
    const FLOATS: &str =
        "the referenced typed array holds floats, which a where entry does not compare";
    let refusal = |entry: RoleWhereEntry, referenced: &str, reason: &str| {
        Some(RoleWhereRefusal {
            entry,
            referenced: referenced.to_string(),
            reason: reason.to_string(),
        })
    };
    for (referring, referenced) in leaf.property_agreement().into_iter().flatten() {
        let entry = RoleWhereEntry::Equality(referring.to_string());
        if referenced.starts_with('$') && !is_referenced_system_agreement_property(referenced) {
            return Ok(refusal(
                entry,
                referenced,
                "only the referenced document's $ownerId, $creatorId and $id system properties \
                 may be agreed with",
            ));
        }
        if let Some(reason) =
            where_referenced_side_unread_error(source, referenced, source_records_creator_id)
        {
            return Ok(refusal(entry, referenced, reason));
        }
        match source
            .flattened_properties()
            .get(referenced)
            .map(|property| &property.property_type)
        {
            Some(DocumentPropertyType::Object(_)) => {
                return Ok(refusal(
                    entry,
                    referenced,
                    "agreement properties must be plain values, not object containers",
                ))
            }
            Some(DocumentPropertyType::TypedArray(list))
                if WhereLiteralKind::of(&list.item_type).is_none() =>
            {
                return Ok(refusal(entry, referenced, FLOATS))
            }
            _ => {}
        }
    }
    for (referenced, condition) in leaf.where_conditions().into_iter().flatten() {
        let entry = RoleWhereEntry::Condition(condition.to_string());
        if let Some(reason) =
            where_referenced_side_unread_error(source, referenced, source_records_creator_id)
        {
            return Ok(refusal(entry, referenced, reason));
        }
        if condition.reads_a_list() {
            let Some(list) = typed_array_property(source.flattened_properties(), referenced) else {
                return Ok(refusal(
                    entry,
                    referenced,
                    "contains and containsAll read the elements of a typed array, and the \
                     referenced property is none",
                ));
            };
            if WhereLiteralKind::of(&list.item_type).is_none() {
                return Ok(refusal(entry, referenced, FLOATS));
            }
            continue;
        }
        let Some(literal_kind) = WhereLiteralKind::of_referenced(source, referenced) else {
            return Ok(refusal(
                entry,
                referenced,
                "the referenced property holds no single value a where entry compares: a float, \
                 an object or an array",
            ));
        };
        if let Some(reason) = where_condition_literal_error(
            source,
            source_definitions,
            referenced,
            literal_kind,
            condition,
        )? {
            return Ok(refusal(entry, referenced, &reason));
        }
        if matches!(condition, WhereCondition::Ordering { .. })
            && literal_kind != WhereLiteralKind::Integer
        {
            return Ok(refusal(
                entry,
                referenced,
                "an ordering compares integers, and the referenced property is no integer",
            ));
        }
    }
    Ok(None)
}

/// Why the property `property` of `source`, the referenced side of a `where` entry, holds no
/// value the entry could read, `None` when it does: `$creatorId` on a type that records none
/// (`records_creator_id`, resolved by the caller from the type's contract), a property the type
/// does not define, or one no stored document carries. `$ownerId` and `$id` always hold one.
/// Shared by the role checks here and contract create's checks of `refersTo` and role leaves.
pub fn where_referenced_side_unread_error(
    source: DocumentTypeRef,
    property: &str,
    records_creator_id: bool,
) -> Option<&'static str> {
    if is_referenced_system_agreement_property(property) {
        return (property == CREATOR_ID && !records_creator_id).then_some(
            "the referenced document type does not record $creatorId: only transferable or \
             tradeable document types of a format-1 contract do",
        );
    }
    if source.flattened_properties().get(property).is_none() {
        return Some("the referenced document type does not define the referenced property");
    }
    if is_transient(source, property) {
        return Some(
            "the referenced property is transient or inside a transient object: no stored \
             document carries its value, so none could be compared with",
        );
    }
    None
}

/// Why the leaf `leaf` of a role cannot find its members in `source`, the document type it
/// names, `None` when it can: it reads nothing under a field the source's moderators change;
/// the source is neither indexOnly nor private, nor a type whose documents leave state only
/// through a moderator's recorded removal (a leaf names no kind: the source's own decides it); an
/// `inList` list qualifies; and a `findBy` names exactly the properties of a unique index of the
/// source, each stored, frozen once written, and an identity where the acting one fills it. What
/// a property of the acted-on document fills is judged with each type naming the role. Shared by
/// the leaves of this contract, judged here, and those of another, judged against that contract's
/// stored state at registration.
pub fn role_source_error(leaf: RoleLeaf, source: DocumentTypeRef) -> Option<String> {
    let source_name = source.name();
    for read in leaf.source_reads() {
        let top_level = read.split('.').next().unwrap_or(read);
        if source.moderator_changeable_fields().contains(top_level) {
            return Some(format!(
                "reads \"{read}\" of \"{source_name}\", which sits under \"{top_level}\", a field \
                 its moderators change: moderators would grant or revoke the role on documents \
                 they do not own"
            ));
        }
    }
    if source.index_only() || source.is_private() {
        return Some(format!(
            "finds \"{source_name}\", an indexOnly or private type, whose documents a role \
             cannot read"
        ));
    }
    if let Some(reason) = actor_comparison_error(leaf, source) {
        return Some(reason);
    }
    if let RoleLeaf::Lookup(target) = leaf {
        if let Some(list) = target.as_list_element_reference() {
            return list
                .referenced_side_error(source)
                .map(|reason| format!("inList: {reason}"));
        }
    }
    // A leaf names no kind: the found type's own, as a `refersTo` check reads it, decides it,
    // and a role finds the documents of a permanent or a deletable type alone
    if source.document_reference_kind() == DocumentReferenceKind::Moderated {
        return Some(format!(
            "finds \"{source_name}\", whose documents leave state only through a moderator's \
             recorded removal: a role finds the documents of a permanent or deletable type"
        ));
    }
    let RoleLeaf::Lookup(target) = leaf else {
        return None;
    };
    let lookup = target
        .as_any_document_reference()
        .and_then(|declaration| declaration.lookup)?;
    // Judged for every declared role, not only with each type naming it: a role is fixed once
    // declared, so one no type names yet must be one a type could name
    if let Err(reason) = lookup.resolve_index(source) {
        return Some(format!("findBy: {reason}"));
    }
    // An index may name a property twice, and `resolve_index`, which judges the references of
    // shipped protocol versions too, then takes one that leaves a key out. As many properties
    // as keys, each key among them, are exactly the keys
    let over_every_key = source.indexes().values().any(|index| {
        index.unique
            && index.bucketing().is_none()
            && index.properties.len() == lookup.keys.len()
            && lookup.keys.keys().all(|key| {
                index
                    .properties
                    .iter()
                    .any(|property| property.name == *key)
            })
    });
    if !over_every_key {
        return Some(format!(
            "findBy: \"{source_name}\" has no unique index over exactly ({}): one of as many \
             properties names a property twice and leaves another out",
            lookup.find_by_names()
        ));
    }
    for (key, binding) in &lookup.keys {
        if is_transient(source, key) {
            return Some(format!(
                "finds by \"{key}\" of \"{source_name}\", which is transient or inside a \
                 transient object: its value is never stored, so no member could be found"
            ));
        }
        if *binding == LookupKeySource::ActorId && !holds_an_identity(source, key) {
            return Some(format!(
                "finds by \"{key}\" from \"{ACTOR_ID}\", but \"{key}\" is no identifier property \
                 of \"{source_name}\": only $ownerId, $creatorId or an identifier property can be \
                 the acting identity"
            ));
        }
        let frozen = if key == OWNER_ID {
            !changes_hands(source)
        } else if key.starts_with('$') {
            system_value_is_frozen(key)
        } else {
            source_is_frozen(source, key)
        };
        if !frozen {
            return Some(format!(
                "finds by \"{key}\", which \"{source_name}\"'s documents may change: the key a \
                 role finds its members by must be frozen once written"
            ));
        }
    }
    None
}

/// Whether the value `property` names of a document of `source` can be the acting identity:
/// `$ownerId`, `$creatorId` or an identifier property.
fn holds_an_identity(source: DocumentTypeRef, property: &str) -> bool {
    matches!(property, OWNER_ID | CREATOR_ID)
        || source
            .flattened_properties()
            .get(property)
            .is_some_and(|property| property.property_type.is_identifier())
}

/// Why the `where` of `leaf` compares the acting identity, an identifier, with a value of
/// `source` that is none, `None` when it does not: an equality with `"$actorId"` faces
/// `$ownerId`, `$creatorId` or an identifier property, a `notEqual` bounded by it an identifier
/// property, a `contains` bounded by it an array of identifiers. Across kinds an equality or a
/// `contains` never holds and a `notEqual` always does, so the gate would close the role or
/// mean nothing.
fn actor_comparison_error(leaf: RoleLeaf, source: DocumentTypeRef) -> Option<String> {
    let source_name = source.name();
    if let Some(referenced) = leaf
        .property_agreement()
        .and_then(|pairs| pairs.get(ACTOR_ID))
    {
        if !holds_an_identity(source, referenced) {
            return Some(format!(
                "compares where \"{referenced}\" with \"{ACTOR_ID}\", but \"{referenced}\" is no \
                 identifier property of \"{source_name}\": only $ownerId, $creatorId or an \
                 identifier property can be the acting identity"
            ));
        }
    }
    for (referenced, condition) in leaf.where_conditions().into_iter().flatten() {
        match condition {
            WhereCondition::NotEqual(WhereNotEqualBound::Actor)
                if !holds_an_identity(source, referenced) =>
            {
                return Some(format!(
                    "bounds where \"{referenced}\" by \"{ACTOR_ID}\", but \"{referenced}\" is no \
                     identifier property of \"{source_name}\": a notEqual across kinds always \
                     holds"
                ));
            }
            WhereCondition::Contains(WhereContainsBound::Actor) => {
                let holds_identifiers = typed_array_property(
                    source.flattened_properties(),
                    referenced,
                )
                .is_some_and(|list| {
                    WhereLiteralKind::of(&list.item_type) == Some(WhereLiteralKind::Identifier)
                });
                if !holds_identifiers {
                    return Some(format!(
                        "bounds where \"{referenced}\" by \"{ACTOR_ID}\", but \"{referenced}\" is no \
                         array of identifiers of \"{source_name}\": a contains across kinds \
                         never holds"
                    ));
                }
            }
            _ => {}
        }
    }
    None
}
