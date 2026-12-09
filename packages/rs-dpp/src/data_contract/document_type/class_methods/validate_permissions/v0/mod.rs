//! Generation 0 of the registration checks of document permissions: of a document type's
//! rules against the type ([`validate_document_type_permissions_v0`]), and of the rules and the
//! contract's shared roles against the contract's other types ([`contract`]).

pub(super) mod contract;

use super::facts::changes_hands;

use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
use crate::data_contract::document_type::class_methods::try_from_schema::typed_properties::TypedSource;
use crate::data_contract::document_type::class_methods::try_from_schema::{
    aggregate_state_reads, validate_property_constraint_reads,
};
use crate::data_contract::document_type::permissions::{
    DocumentAction, PermissionFields, PermissionSubject, ACTOR_ID, PERMISSIONS, RULE_FIELDS,
    RULE_WHEN,
};
use crate::data_contract::document_type::property::{
    names_the_writer, DocumentPropertyReferenceTarget, LookupKeyParam, LookupKeySource,
    WhereCondition, WhereContainsBound, WhereNotEqualBound,
};
use crate::data_contract::document_type::property_constraints::{
    ConstraintComparison, PropertyConstraint,
};
use crate::data_contract::document_type::restricted_creation::CreationRestrictionMode;
use crate::data_contract::document_type::v2::DocumentTypeV2;
use crate::data_contract::document_type::{property_names, DocumentTypeRef};
use crate::data_contract::errors::DataContractError;
use crate::document::property_names::OWNER_ID;
use crate::document::transfer::Transferable;
use crate::nft::TradeMode;
use crate::version::PlatformVersion;
use platform_value::{Identifier, Value, ValueMapHelper};
use std::collections::{BTreeMap, BTreeSet};

/// The checks of [`validate_document_type_permissions`], generation 0:
///
/// * the type is neither indexOnly nor private, declares no `creationRestrictionMode` (the
///   create rules answer who creates) and no `canBeDeleted: "onlyWhenConsumed"`;
/// * at most `max_permission_rules_per_document_type` rules, each granting only what the type
///   can do (`replace` a mutable type, `delete` a deletable one, `erase` an erasable one,
///   `transfer` a transferable one, `update_price` and `purchase` a traded one), covering only
///   its top-level properties and none its moderators change;
/// * `$owner` and `$creator`, who on a create are the writer, never in a create rule, and
///   `$creator` only where the type records a creator, or never changes hands;
/// * each `when` reads what a `propertyConstraints` rule may read of the type, within the
///   limits on rules and totals;
/// * no reference reads `$ownerId` where the writer stands, which on a type with permissions
///   is the document's owner: the writer is `$actorId` ([`owner_read_as_the_writer`]);
/// * an `ownerRefersTo` or `creatorRefersTo` is in commitment form, every leaf finding a
///   document of the writer's by a function over the referring document; whether the found
///   type never changes hands is checked with the contract's other types;
/// * a type whose moderators delete has a create rule for someone beside the contract owner,
///   as a shortcut type needs a creation mode other than the contract owner's or nobody's.
#[allow(clippy::too_many_arguments)]
pub(super) fn validate_document_type_permissions_v0(
    document_type: &DocumentTypeV2,
    type_name: &str,
    schema_defs: Option<&BTreeMap<String, Value>>,
    typed: Option<TypedSource<'_>>,
    data_contract_system_version: u16,
    contract_config_version: u16,
    platform_version: &PlatformVersion,
) -> Result<(), DataContractError> {
    let error = |message: String| permissions_error(type_name, message);
    let Some(permissions) = &document_type.permissions else {
        return Ok(());
    };
    let limits = &platform_version.system_limits;
    let max_rules = limits.max_permission_rules_per_document_type;
    if permissions.rules.len() > usize::from(max_rules) {
        return Err(error(format!(
            "declares {} rules, above the maximum of {max_rules}",
            permissions.rules.len()
        )));
    }

    if document_type.index_only {
        return Err(error(
            "is declared on an indexOnly type, whose deletes rebuild its entries with the \
             signer as their owner"
                .to_string(),
        ));
    }
    if document_type.private_document.is_some() {
        return Err(error(
            "is declared on a private type, whose documents no one replaces or deletes".to_string(),
        ));
    }
    // A type built from its definition holds no schema: the keyword is the definition's
    let declares_creation_mode = match typed {
        Some(typed) => typed.definition.creation_restriction_mode.is_some(),
        None => document_type
            .schema
            .to_map()
            .ok()
            .and_then(|map| {
                map.get_optional_key(property_names::CREATION_RESTRICTION_MODE)
                    .map(|_| ())
            })
            .is_some(),
    };
    if declares_creation_mode {
        return Err(error(format!(
            "is declared beside {}, which answers who creates: the create rules answer it on a \
             type with permissions",
            property_names::CREATION_RESTRICTION_MODE
        )));
    }
    if document_type.documents_deleted_only_when_consumed {
        return Err(error(
            "is declared on a type whose documents are deleted only when consumed: a consume \
             into a type with permissions needs its owner's unconditional delete, which needs \
             `canBeDeleted: true`"
                .to_string(),
        ));
    }

    let as_ref = DocumentTypeRef::V2(document_type);
    let records_creator = as_ref
        .should_use_creator_id(
            data_contract_system_version,
            contract_config_version,
            platform_version,
        )
        .map_err(|error| DataContractError::Unsupported(error.to_string()))?;
    let moderator_fields = &document_type.moderator_changeable_fields;
    let max_nodes = limits.max_property_constraint_nodes;
    let mut aggregates = BTreeSet::new();
    for (name, rule) in &permissions.rules {
        let rule_error = |message: String| error(format!("rule \"{name}\" {message}"));
        for action in &rule.actions {
            let capable = match action {
                DocumentAction::Create => true,
                DocumentAction::Replace => document_type.documents_mutable,
                DocumentAction::Delete => document_type.documents_can_be_deleted,
                DocumentAction::Erase => document_type.documents_can_be_erased,
                DocumentAction::Transfer => {
                    document_type.documents_transferable != Transferable::Never
                }
                DocumentAction::UpdatePrice | DocumentAction::Purchase => {
                    document_type.trade_mode != TradeMode::None
                }
            };
            if !capable {
                return Err(rule_error(format!(
                    "grants {action}, which the type can not do: a rule never widens what a \
                     type's documents can be"
                )));
            }
        }
        if let Some(PermissionFields::Named(fields)) = &rule.fields {
            for field in fields {
                if !document_type.properties.contains_key(field) {
                    return Err(rule_error(format!(
                        "{RULE_FIELDS} lists \"{field}\", which is no top-level property of \
                         the type"
                    )));
                }
                if moderator_fields.contains(field) {
                    return Err(rule_error(format!(
                        "{RULE_FIELDS} lists \"{field}\", which the type's moderators change \
                         (moderatorAbilities.changeFields): no rule grants a moderator's field"
                    )));
                }
            }
        }
        if rule.grants(DocumentAction::Create) {
            for subject in [PermissionSubject::Owner, PermissionSubject::Creator] {
                if rule.names(&subject) {
                    return Err(rule_error(format!(
                        "grants a create to {subject}, who on a create is the writer, so it \
                         would grant every identity: name {} instead",
                        PermissionSubject::AUTHENTICATED
                    )));
                }
            }
        }
        if rule.names(&PermissionSubject::Creator) && changes_hands(as_ref) && !records_creator {
            return Err(rule_error(format!(
                "names {}, but the type's documents change hands and its contract records no \
                 creator for them",
                PermissionSubject::CREATOR
            )));
        }
        if let Some(when) = &rule.when {
            let subject = format!("rule \"{name}\" {RULE_WHEN}");
            validate_property_constraint_reads(
                document_type,
                schema_defs,
                typed,
                &subject,
                &when.with_actor_read_as_owner(),
                true,
                false,
                &error,
                platform_version,
            )?;
            let nodes = when.node_count();
            if nodes > usize::from(max_nodes) {
                return Err(rule_error(format!(
                    "{RULE_WHEN} has {nodes} nodes, above the maximum of {max_nodes}"
                )));
            }
            if let Some((repeat, earlier)) = when.repeated_condition() {
                return Err(rule_error(format!(
                    "{RULE_WHEN} at {repeat} repeats the condition at {earlier}"
                )));
            }
            aggregates.extend(when.aggregate_reads());
        }
    }
    let max_aggregates = limits.max_property_constraint_aggregates;
    let aggregate_count = aggregates
        .into_iter()
        .map(|read| aggregate_state_reads(read, &document_type.flattened_properties))
        .fold(0usize, usize::saturating_add);
    if aggregate_count > usize::from(max_aggregates) {
        return Err(error(format!(
            "reads {aggregate_count} distinct countOf and sumOf totals in its conditions, above \
             the maximum of {max_aggregates}"
        )));
    }

    // Each role the rules name is looked up for every action it judges: its leaves count
    // against the type's reference budget. Its expression is held to the limits of any once
    // the contract is parsed, with every declared role
    let max_references = limits.max_references_per_document;
    let declared_references = as_ref
        .reference_declarations()
        .map(|(_, reference)| reference.max_references())
        .fold(0u32, u32::saturating_add);
    let role_leaves = permissions
        .roles
        .values()
        .map(|target| u32::try_from(target.leaves_with_paths().len()).unwrap_or(u32::MAX))
        .fold(0u32, u32::saturating_add);
    let references = declared_references.saturating_add(role_leaves);
    if references > u32::from(max_references) {
        return Err(error(format!(
            "names roles of {role_leaves} leaves, which with the type's references read up to \
             {references} documents per action, above the maximum of {max_references}"
        )));
    }

    if let Some(refusal) = owner_read_as_the_writer(document_type) {
        return Err(error(refusal));
    }

    for (keyword, reference) in [
        (
            property_names::OWNER_REFERS_TO,
            &document_type.owner_reference,
        ),
        (
            property_names::CREATOR_REFERS_TO,
            &document_type.creator_reference,
        ),
    ] {
        let Some(target) = reference else {
            continue;
        };
        if let Some((leaf, reason)) = membership_leaf(target, document_type.data_contract_id) {
            let at = if leaf.is_empty() {
                String::new()
            } else {
                format!(" {leaf}")
            };
            return Err(error(format!(
                "is declared beside {keyword}{at} in membership form, which answers who writes: \
                 {reason}. Declare who writes as a role in the create rules instead"
            )));
        }
    }

    if document_type.documents_can_be_deleted_by_moderators {
        let others_create = permissions
            .rules_granting(DocumentAction::Create)
            .any(|(_, rule)| {
                rule.subjects
                    .iter()
                    .any(|subject| *subject != PermissionSubject::ContractOwner)
            });
        if !others_create {
            return Err(error(
                "is declared on a type whose moderators delete, but no create rule names anyone \
                 beside the contract owner, whose documents moderators do not delete"
                    .to_string(),
            ));
        }
    }
    Ok(())
}

/// Where a reference of `document_type`, a type with permissions, reads `$ownerId` where the
/// writer stands, the rest of a refusal naming the type, `None` when none does: a `findBy`
/// source, a param of a `findBy` or `validWhen` function, the referring side of a `where`
/// equality, the bound of a `notEqual` or a `contains`. On a type with permissions `$ownerId`
/// is the document's owner, and the writer is `$actorId`. `contractRequirements.owner` is no
/// such place: it states that the document's owner owns the contract named, a fact about the
/// document, which is read against its owner.
fn owner_read_as_the_writer(document_type: &DocumentTypeV2) -> Option<String> {
    for (holder, reference) in DocumentTypeRef::V2(document_type).reference_declarations() {
        let Some(target) = reference.target() else {
            continue;
        };
        for (leaf_path, leaf) in target.leaves_with_paths() {
            let Some(place) = owner_as_writer_in_leaf(leaf) else {
                continue;
            };
            let at = if leaf_path.is_empty() {
                String::new()
            } else {
                format!(" {leaf_path}")
            };
            return Some(format!(
                "is declared beside a reference on \"{}\"{at} that reads \"{OWNER_ID}\" as the \
                 writer, {place}: on a type with permissions \"{OWNER_ID}\" is the document's \
                 owner, and the writer is \"{ACTOR_ID}\"",
                holder.path()
            ));
        }
    }
    None
}

/// Where the reference leaf `leaf` reads `$ownerId` as the writer, `None` when it does not.
fn owner_as_writer_in_leaf(leaf: &DocumentPropertyReferenceTarget) -> Option<String> {
    let (agreement, conditions, lookup) = match leaf {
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
        DocumentPropertyReferenceTarget::ListElement(list) => {
            (&list.property_agreement, &list.where_conditions, None)
        }
        _ => return None,
    };
    if let Some(referenced) = agreement.get(OWNER_ID) {
        return Some(format!("as where \"{referenced}\" compares it"));
    }
    for (referenced, condition) in conditions {
        if matches!(
            condition,
            WhereCondition::NotEqual(WhereNotEqualBound::Writer)
                | WhereCondition::Contains(WhereContainsBound::Writer)
        ) {
            return Some(format!("as the bound of where \"{referenced}\""));
        }
    }
    let lookup = lookup?;
    for (key, source) in &lookup.keys {
        match source {
            LookupKeySource::OwnerId => return Some(format!("as the source of findBy \"{key}\"")),
            LookupKeySource::Hash(function)
                if function.params.contains(&LookupKeyParam::Writer) =>
            {
                return Some(format!("as a param of findBy \"{key}\""))
            }
            _ => {}
        }
    }
    lookup
        .choose_first
        .as_ref()
        .filter(|choose_first| {
            choose_first
                .valid_when
                .params
                .contains(&LookupKeyParam::Writer)
        })
        .map(|_| "as a param of chooseFirst validWhen".to_string())
}

/// The first leaf of the `ownerRefersTo` or `creatorRefersTo` `target` in membership form,
/// with why; `None` when every leaf is in commitment form, as far as the declaring type can
/// tell: a document lookup whose `findBy` holds a function reading a property of the referring
/// document, finding a document of the writer's own (a `findBy` or `where` entry
/// `"$ownerId": "$ownerId"`), in the contract `data_contract_id` (a `contractId` naming it is a
/// reference within it). That the found type never changes hands is checked with the
/// contract's other types ([`contract`]).
fn membership_leaf(
    target: &DocumentPropertyReferenceTarget,
    data_contract_id: Identifier,
) -> Option<(String, &'static str)> {
    for (leaf_path, leaf) in target.leaves_with_paths() {
        let reason = match leaf.as_any_document_reference() {
            Some(declaration) => match declaration.lookup {
                Some(lookup) => {
                    let reads_document = lookup
                        .hash_key()
                        .is_some_and(|(_, key)| key.properties_read().next().is_some());
                    let writers_own = lookup
                        .keys
                        .get(OWNER_ID)
                        .is_some_and(LookupKeySource::is_writer)
                        || declaration
                            .property_agreement
                            .iter()
                            .any(|(referring, referenced)| {
                                names_the_writer(referring) && referenced == OWNER_ID
                            });
                    if !reads_document {
                        Some(
                            "its findBy holds no function reading a property of the referring \
                             document, so it finds a document by the writer alone",
                        )
                    } else if !writers_own {
                        Some("it does not find a document of the writer's own")
                    } else if declaration
                        .contract_id
                        .is_some_and(|contract_id| contract_id != data_contract_id)
                    {
                        Some("it finds a document of another contract")
                    } else {
                        None
                    }
                }
                None => Some("it finds a document by id, not by findBy"),
            },
            None => Some("it holds of the writer, whatever the document says"),
        };
        if let Some(reason) = reason {
            return Some((leaf_path, reason));
        }
    }
    None
}

/// Whether `condition` is, or holds as a direct child of a top-level `allOf`, the equality
/// of `$actorId` and `owner` (`$old.$ownerId` or `$ownerId`), either way round.
pub(super) fn carries_owner_check(condition: Option<&PropertyConstraint>, owner: &str) -> bool {
    let is_check = |condition: &PropertyConstraint| match condition {
        PropertyConstraint::IdentifierCompareProperties {
            comparison,
            left,
            right,
        } => {
            *comparison == ConstraintComparison::Equal
                && ((left == ACTOR_ID && right == owner) || (left == owner && right == ACTOR_ID))
        }
        _ => false,
    };
    match condition {
        None => false,
        Some(PropertyConstraint::AllOf(conditions)) => conditions.iter().any(is_check),
        Some(condition) => is_check(condition),
    }
}

/// The `creationRestrictionMode` a shortcut type closes its creation with: the contract
/// owner's alone.
pub(super) fn shortcut_creation_is_contract_owners(document_type: DocumentTypeRef) -> bool {
    document_type.creation_restriction_mode() == CreationRestrictionMode::OwnerOnly
}

/// The refusal of the type `type_name`'s `permissions`, `message` saying why.
fn permissions_error(type_name: &str, message: impl std::fmt::Display) -> DataContractError {
    DataContractError::InvalidContractStructure(format!(
        "document type \"{type_name}\" {PERMISSIONS} {message}"
    ))
}
