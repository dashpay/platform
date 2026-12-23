//! What an update may require of the documents of a type with `permissions`.
//!
//! A type's rules are fixed when it is created, so what an update adds as required has to be
//! covered by a rule the type already has. Without one, a write leaving the property out breaks
//! the schema (10101), a write setting it is refused by the permissions (40156), and no later
//! update can repair either.
//!
//! What covers a property is what the permission decision takes
//! ([`PermissionRule::covers`](crate::data_contract::document_type::permissions::PermissionRule::covers)):
//!
//! * `["*"]` covers every top-level property, one added later included, but those the type's
//!   moderators change (`moderatorAbilities.changeFields`), which no rule covers;
//! * named `fields` cover the top-level properties they list, an object with everything in it.
//!   So they cover a member added inside an object they list, and never a top-level property
//!   added later;
//! * rules never combine: one rule has to cover everything a write has to set;
//! * a top-level `generatedFrom` property needs no grant, but its params do.
//!
//! The two actions that set properties are judged apart, each by what its holders keep:
//!
//! * **replace**: the next replace of a document stored before the update has to set every
//!   top-level property the update adds as required, and to change every object the document
//!   holds that gains a required member. A document may be older than earlier updates too, so
//!   what those added counts with it. Beside that it sends every required `transient` property,
//!   which always counts as changed. One rule covering all of it is enough, once its holder has
//!   set the property on a stored document, since every other rule works on that document again.
//!   But a `when` may never hold for some of the stored documents, so that rule needs to have
//!   none, or one that is the owner check, which says who acts and not on what. Without such a
//!   rule, every rule that could permit a replace has to cover all of it: then each still permits
//!   what it did, since no `when` reads a property added after it;
//! * **create**: every create has to set the top-level properties the update adds as required, so
//!   every rule that could permit a create has to cover them. One that does not would never
//!   permit a create again, whatever the other rules cover. A member added inside an object
//!   changes nothing here: a create setting the object needs a rule covering it either way.
//!
//! A rule that could permit nothing before the update is not judged, since the update takes
//! nothing from its holders, and neither is an action no rule grants: a locked type
//! (`permissions: {}`), or a type no rule replaces.
//!
//! Who holds a rule is not judged.

use crate::consensus::basic::data_contract::DataContractInvalidRequiredFieldsUpdateError;
use crate::data_contract::document_type::accessors::{
    DocumentTypeV0Getters, DocumentTypeV2Getters,
};
use crate::data_contract::document_type::permissions::{
    is_owner_check, DocumentAction, DocumentPermissions, DocumentTypePermissionsGetters,
    PermissionRule,
};
use crate::data_contract::document_type::property::{
    top_level_property, DocumentProperty, DocumentPropertyType,
};
use crate::data_contract::document_type::property_constraints::STORED_OWNER_ID;
use crate::data_contract::document_type::DocumentTypeRef;
use crate::data_contract::INITIAL_DATA_CONTRACT_VERSION;
use crate::validation::SimpleConsensusValidationResult;
use indexmap::IndexMap;
use std::collections::BTreeSet;

impl DocumentTypeRef<'_> {
    /// Refuses an update that requires of a write what the type's rules do not cover, as the
    /// module documentation describes. The rules are the new type's, which are this type's.
    pub(super) fn validate_added_requirements_covered(
        &self,
        new_document_type: DocumentTypeRef,
    ) -> SimpleConsensusValidationResult {
        let Some(permissions) = new_document_type.permissions() else {
            return SimpleConsensusValidationResult::new();
        };
        let (old, new) = (self.properties(), new_document_type.properties());
        let properties = added_required_properties(old, new);
        let members = added_required_members(old, new);
        let moderator_fields = new_document_type.moderator_changeable_fields();
        let refusal = uncovered_replace(permissions, old, &properties, &members, moderator_fields)
            .or_else(|| uncovered_create(permissions, old, &properties, moderator_fields));
        match refusal {
            Some(refusal) => SimpleConsensusValidationResult::new_with_error(
                DataContractInvalidRequiredFieldsUpdateError::new(
                    self.name().clone(),
                    format!(
                        "{refusal}. The rules are fixed when the type is created: fields [\"*\"] \
                         cover a property added later, and fields listing an object cover a \
                         member added inside it. Add it as optional"
                    ),
                )
                .into(),
            ),
            None => SimpleConsensusValidationResult::new(),
        }
    }
}

/// Why some document stored before the update could never be replaced again, if so. One property
/// is named and not all of them, since a client reads no error above 2,000 bytes.
fn uncovered_replace(
    permissions: &DocumentPermissions,
    old: &IndexMap<String, DocumentProperty>,
    properties: &[AddedRequirement],
    members: &[AddedRequirement],
    moderator_fields: &BTreeSet<String>,
) -> Option<String> {
    let covers = |rule: &PermissionRule, fields: &BTreeSet<&str>| {
        rule.covers(fields.iter().copied(), moderator_fields)
    };
    let added = || properties.iter().chain(members);
    let first = added().next()?;
    let sent_by_every_replace = required_transient_properties(old);
    let set_by_the_next_replace = sent_by_every_replace
        .iter()
        .copied()
        .chain(set_for_earlier_updates(old))
        .chain(added().flat_map(|added| added.fields.iter().copied()))
        .collect();
    // The rules that could permit a replace before the update; `all` holds where there are none
    let rules: Vec<&PermissionRule> = permissions
        .rules_granting(DocumentAction::Replace)
        .map(|(_, rule)| rule)
        .filter(|rule| covers(rule, &sent_by_every_replace))
        .collect();
    if rules
        .iter()
        .any(|rule| grants_for_every_document(rule) && covers(rule, &set_by_the_next_replace))
        || rules
            .iter()
            .all(|rule| covers(rule, &set_by_the_next_replace))
    {
        return None;
    }
    // The one no rule covers even by itself, or the first where only together none does
    let path = &added()
        .find(|added| !rules.iter().any(|rule| covers(rule, &added.fields)))
        .unwrap_or(first)
        .path;
    Some(format!(
        "new required field '{path}' can not be added: no single rule of the type's permissions \
         granting replace without a condition covers everything a replace of a document stored \
         before would have to set"
    ))
}

/// Whether the replaces `rule` grants do not depend on the stored document: it has no `when`, or
/// one that is the owner check alone, which a rule naming an open role has to carry.
fn grants_for_every_document(rule: &PermissionRule) -> bool {
    rule.when
        .as_ref()
        .is_none_or(|when| is_owner_check(when, STORED_OWNER_ID))
}

/// The first rule, in name order, that could permit a create and never could again, if any.
fn uncovered_create(
    permissions: &DocumentPermissions,
    old: &IndexMap<String, DocumentProperty>,
    properties: &[AddedRequirement],
    moderator_fields: &BTreeSet<String>,
) -> Option<String> {
    let set_by_every_create = set_by_every_create(old);
    permissions
        .rules_granting(DocumentAction::Create)
        .filter(|(_, rule)| rule.covers(set_by_every_create.iter().copied(), moderator_fields))
        .find_map(|(name, rule)| {
            let added = properties
                .iter()
                .find(|added| !rule.covers(added.fields.iter().copied(), moderator_fields))?;
            Some(format!(
                "new required field '{}' can not be added: the rule \"{name}\" of the type's \
                 permissions grants create and does not cover it, so it could permit no create \
                 any more",
                added.path
            ))
        })
}

/// A property, or a member of an object, an update adds as required.
struct AddedRequirement<'a> {
    /// Its dotted path.
    path: String,
    /// The top-level properties a write has to set for it.
    fields: BTreeSet<&'a str>,
}

/// The top-level properties `new` requires that `old` does not hold.
fn added_required_properties<'a>(
    old: &IndexMap<String, DocumentProperty>,
    new: &'a IndexMap<String, DocumentProperty>,
) -> Vec<AddedRequirement<'a>> {
    new.iter()
        .filter(|(name, property)| property.required && !old.contains_key(*name))
        .map(|(name, property)| AddedRequirement {
            path: name.clone(),
            fields: set_for(name, property).into_iter().collect(),
        })
        .collect()
}

/// The first member each top-level object of `old` gains in `new` as required. An object the
/// type does not store holds nothing a replace would have to change, so a `transient` one is
/// left out, and so are the members of an object `new` adds, which no stored document holds.
fn added_required_members<'a>(
    old: &IndexMap<String, DocumentProperty>,
    new: &'a IndexMap<String, DocumentProperty>,
) -> Vec<AddedRequirement<'a>> {
    new.iter()
        .filter(|(_, property)| !property.transient)
        .filter_map(|(name, property)| {
            let old_members = members(old.get(name)?)?;
            Some(AddedRequirement {
                path: first_added_required_member(old_members, members(property)?, name)?,
                fields: BTreeSet::from([name.as_str()]),
            })
        })
        .collect()
}

/// The path of the first member the object at `path` gains as required, at any depth of the
/// objects it keeps.
fn first_added_required_member(
    old: &IndexMap<String, DocumentProperty>,
    new: &IndexMap<String, DocumentProperty>,
    path: &str,
) -> Option<String> {
    new.iter().find_map(|(name, member)| {
        let path = format!("{path}.{name}");
        match old.get(name) {
            Some(old_member) => {
                first_added_required_member(members(old_member)?, members(member)?, &path)
            }
            None => member.required.then_some(path),
        }
    })
}

/// The top-level properties a document stored before earlier updates may still have to set for
/// what they added as required: the objects that gained a member, and what a `generatedFrom`
/// property is generated from. Any other top-level property an update added is left out, since
/// only `["*"]` covered it, which covers the rest too.
///
/// A member that carried `requiredSince` from the start, in an object or a type an update added,
/// reads the same and counts, though every stored document holds it. At worst an update is
/// refused that separate rules for separate objects would have served.
fn set_for_earlier_updates(
    properties: &IndexMap<String, DocumentProperty>,
) -> impl Iterator<Item = &str> {
    properties
        .iter()
        .filter(|(_, property)| {
            !property.transient
                && (property.generated_from.is_some() && is_required_later(property)
                    || members(property).is_some_and(holds_a_member_required_later))
        })
        .flat_map(|(name, property)| set_for(name, property))
}

/// Whether a member at any depth is one an update may have added as required.
fn holds_a_member_required_later(object: &IndexMap<String, DocumentProperty>) -> bool {
    object.values().any(|member| {
        is_required_later(member) || members(member).is_some_and(holds_a_member_required_later)
    })
}

/// Whether `property` is required from a version above the one a contract is created at, which
/// only an update's is.
fn is_required_later(property: &DocumentProperty) -> bool {
    property
        .required_since
        .is_some_and(|version| version > INITIAL_DATA_CONTRACT_VERSION)
}

/// The top-level properties every replace changes: the required `transient` ones, which it has
/// to send and no stored document holds.
fn required_transient_properties(
    properties: &IndexMap<String, DocumentProperty>,
) -> BTreeSet<&str> {
    properties
        .iter()
        .filter(|(_, property)| property.transient && property.required)
        .map(|(name, _)| name.as_str())
        .collect()
}

/// The top-level properties every create sets.
fn set_by_every_create(properties: &IndexMap<String, DocumentProperty>) -> BTreeSet<&str> {
    properties
        .iter()
        .filter(|(_, property)| property.required)
        .flat_map(|(name, property)| set_for(name, property))
        .collect()
}

/// The top-level properties a write has to set for the document to hold the top-level property
/// `name`: itself, or for a `generatedFrom` one, whose value the writer does not choose
/// (`ChangeSet::generated_exclusions`), those holding its params, without which it is absent.
fn set_for<'a>(name: &'a str, property: &'a DocumentProperty) -> Vec<&'a str> {
    match &property.generated_from {
        Some(generated_from) => generated_from
            .property_params()
            .map(top_level_property)
            .collect(),
        None => vec![name],
    }
}

/// The members of `property`, `None` when it is no object.
fn members(property: &DocumentProperty) -> Option<&IndexMap<String, DocumentProperty>> {
    match &property.property_type {
        DocumentPropertyType::Object(members) => Some(members),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
