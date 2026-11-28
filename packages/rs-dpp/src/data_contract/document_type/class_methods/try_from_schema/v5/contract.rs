//! The registration checks of document permissions that read more than one document type of
//! the contract, run once every type is parsed, under full validation only.
//!
//! * **The roles.** At most `max_contract_roles`, each named by a letter and up to 63 letters,
//!   digits, underscores or hyphens, and declared in the role grammar. Each leaf of a role a
//!   type names finds a document type of the contract of the kind it declares, through a unique
//!   index whose properties are frozen once written, and reads no field the source type's
//!   moderators change: otherwise moderators could grant or revoke the role on documents they
//!   do not own.
//! * **Open and closed roles.** A role is closed when nobody but the contract owner, or a
//!   closed role, can put a member into it or change what it reads ([`closed_roles`]). A rule
//!   naming an open role grants a create, or acts on the actor's own documents only: its `when`
//!   carries the owner check its actions need ([`owner_check_error`]).
//! * **Consume.** A reference consuming a document of a type with permissions deletes it as
//!   its owner would, without a delete transition, so that type must grant `$owner` an
//!   unconditional delete: the decision a delete by the owner would get is then always
//!   "permitted", and skipping it changes nothing.
//! * **Commitments.** An `ownerRefersTo` or `creatorRefersTo` beside permissions finds a
//!   commitment of the contract whose documents never change hands, so that only the type of
//!   the commitment answers who may commit.

#[cfg(feature = "validation")]
use super::super::v3::reference_expression_error;
use super::roles::{is_role_name, parse_role_target};
use super::{
    carries_owner_check, changes_hands, is_frozen, shortcut_creation_is_contract_owners,
    system_value_is_frozen,
};
use crate::data_contract::config::v3::DataContractConfigGettersV3;
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::accessors::DocumentTypeV2Getters;
use crate::data_contract::document_type::permissions::{
    DocumentAction, DocumentPermissions, DocumentTypePermissionsGetters, PermissionSubject,
};
use crate::data_contract::document_type::property::{
    DocumentPropertyReferenceTarget, DocumentReferenceKind,
};
use crate::data_contract::document_type::property_constraints::{
    PropertyConstraint, STORED_OWNER_ID,
};
use crate::data_contract::document_type::v2::DocumentTypeV2;
use crate::data_contract::document_type::{property_names, DocumentType, DocumentTypeRef};
use crate::data_contract::errors::DataContractError;
use crate::document::property_names::OWNER_ID;
use crate::version::PlatformVersion;
use platform_value::Identifier;
use std::collections::{BTreeMap, BTreeSet};

/// The contract-wide registration checks of document permissions, versioned on
/// `validate_permissions`: `None` refuses nothing, on versions that parse no permissions.
pub(in crate::data_contract) fn validate_contract_permissions(
    document_types: &BTreeMap<String, DocumentType>,
    config: &DataContractConfig,
    data_contract_id: Identifier,
    platform_version: &PlatformVersion,
) -> Result<(), DataContractError> {
    match platform_version
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .validate_permissions
    {
        None => Ok(()),
        Some(0) => validate_contract_permissions_v0(
            document_types,
            config,
            data_contract_id,
            platform_version,
        ),
        Some(version) => Err(DataContractError::Unsupported(format!(
            "validate_permissions version {version} is not supported"
        ))),
    }
}

fn validate_contract_permissions_v0(
    document_types: &BTreeMap<String, DocumentType>,
    config: &DataContractConfig,
    data_contract_id: Identifier,
    platform_version: &PlatformVersion,
) -> Result<(), DataContractError> {
    let limits = &platform_version.system_limits;
    let unsupported = |limit: &str| {
        DataContractError::Unsupported(format!(
            "{limit} is not set at this protocol version, which validates document permissions"
        ))
    };
    let structure = |message: String| DataContractError::InvalidContractStructure(message);

    // The roles as the config declares them, each read in the role grammar
    let mut roles = BTreeMap::new();
    if let Some(declared) = config.roles() {
        let max_roles = limits
            .max_contract_roles
            .ok_or_else(|| unsupported("max_contract_roles"))?;
        if declared.len() > usize::from(max_roles) {
            return Err(structure(format!(
                "config.roles declares {} roles, above the maximum of {max_roles}",
                declared.len()
            )));
        }
        for (name, declaration) in declared {
            if !is_role_name(name) {
                return Err(structure(format!(
                    "config.roles names a role \"{name}\", but a role name is a letter, then up \
                     to 63 letters, digits, underscores or hyphens"
                )));
            }
            let target = parse_role_target(&declaration.0, platform_version)
                .map_err(|message| structure(format!("config.roles role \"{name}\" {message}")))?;
            // Every declared role, named by a rule or not, is a reference expression the
            // contract keeps, held to the limits of any, as the references are where the
            // build validates
            #[cfg(feature = "validation")]
            if let Some(reason) = reference_expression_error(
                &target,
                data_contract_id,
                limits.max_reference_expression_depth,
                limits.max_reference_operands,
            ) {
                return Err(structure(format!(
                    "config.roles role \"{name}\" declares a reference {reason}"
                )));
            }
            roles.insert(name.clone(), target);
        }
    }

    let types: BTreeMap<&str, &DocumentTypeV2> = document_types
        .iter()
        .filter_map(|(name, document_type)| match document_type {
            DocumentType::V2(v2) => Some((name.as_str(), v2)),
            DocumentType::V0(_) | DocumentType::V1(_) => None,
        })
        .collect();

    for (role, target) in &roles {
        validate_role_sources(role, target, &types)?;
    }
    // The index a role's lookup finds its members through, judged with each type naming the
    // role, whose values fill the key beside the acting identity, as an ownerRefersTo's is
    for (type_name, document_type) in &types {
        let Some(permissions) = &document_type.permissions else {
            continue;
        };
        for (role, target) in &permissions.roles {
            for (leaf_path, leaf) in target.leaves_with_paths() {
                let Some(declaration) = leaf.as_any_document_reference() else {
                    continue;
                };
                let (Some(lookup), Some(source)) = (
                    declaration.lookup,
                    types.get(declaration.document_type_name),
                ) else {
                    continue;
                };
                if let Some(reason) = lookup.referenced_side_error(
                    DocumentTypeRef::V2(document_type),
                    None,
                    DocumentTypeRef::V2(source),
                ) {
                    let at = if leaf_path.is_empty() {
                        String::new()
                    } else {
                        format!(" {leaf_path}")
                    };
                    return Err(structure(format!(
                        "document type \"{type_name}\" names the role \"@{role}\"{at}, whose \
                         findBy {reason}"
                    )));
                }
            }
        }
    }

    let max_depth = limits
        .max_role_delegation_depth
        .ok_or_else(|| unsupported("max_role_delegation_depth"))?;
    let closed = closed_roles(&roles, &types, max_depth);

    for (type_name, document_type) in &types {
        let Some(permissions) = &document_type.permissions else {
            continue;
        };
        for (rule_name, rule) in &permissions.rules {
            let Some(open_role) = rule.roles().find(|role| !closed.contains_key(*role)) else {
                continue;
            };
            if let Some(reason) = owner_check_error(&rule.actions, rule.when.as_ref()) {
                return Err(structure(format!(
                    "document type \"{type_name}\" permissions rule \"{rule_name}\" names the \
                     open role \"@{open_role}\", which anyone may enrol in, so {reason}"
                )));
            }
        }
    }

    validate_consumes(document_types, &types, data_contract_id)?;
    validate_commitment_targets(&types)?;
    Ok(())
}

/// Each leaf of the role `role`, `target`, against the type it finds: a document type of the
/// contract of the kind the leaf declares, found through a unique index whose properties are
/// frozen on it, its found properties none its moderators change.
fn validate_role_sources(
    role: &str,
    target: &DocumentPropertyReferenceTarget,
    types: &BTreeMap<&str, &DocumentTypeV2>,
) -> Result<(), DataContractError> {
    let error = |at: &str, message: String| {
        let at = if at.is_empty() {
            String::new()
        } else {
            format!(" {at}")
        };
        DataContractError::InvalidContractStructure(format!(
            "config.roles role \"{role}\"{at} {message}"
        ))
    };
    for (leaf_path, leaf) in target.leaves_with_paths() {
        let source_name = leaf_source_name(leaf);
        let Some(source) = types.get(source_name) else {
            return Err(error(
                &leaf_path,
                format!("finds \"{source_name}\", which is no document type of the contract"),
            ));
        };
        let source_ref = DocumentTypeRef::V2(source);
        for read in leaf_reads(leaf) {
            let top_level = read.split('.').next().unwrap_or(read);
            if source.moderator_changeable_fields.contains(top_level) {
                return Err(error(
                    &leaf_path,
                    format!(
                        "reads \"{read}\" of \"{source_name}\", which its moderators change: \
                         moderators would grant or revoke the role on documents they do not own"
                    ),
                ));
            }
        }
        if let Some(list) = leaf.as_list_element_reference() {
            if let Some(reason) = list.referenced_side_error(source_ref) {
                return Err(error(&leaf_path, format!("inList: {reason}")));
            }
            continue;
        }
        let Some(declaration) = leaf.as_any_document_reference() else {
            continue;
        };
        if declaration.kind != source_ref.document_reference_kind() {
            let declared = match declaration.kind {
                DocumentReferenceKind::Permanent => "permanentDocument",
                DocumentReferenceKind::Moderated => "moderatedDocument",
                DocumentReferenceKind::Deletable => "deletableDocument",
            };
            return Err(error(
                &leaf_path,
                format!(
                    "is a {declared}, but \"{source_name}\" is not a type whose documents leave \
                     state as such a reference's do"
                ),
            ));
        }
        let Some(lookup) = declaration.lookup else {
            continue;
        };
        for key in lookup.keys.keys() {
            let frozen = if key == OWNER_ID {
                !changes_hands(source_ref)
            } else if key.starts_with('$') {
                system_value_is_frozen(key)
            } else {
                is_frozen(source, key)
            };
            if !frozen {
                return Err(error(
                    &leaf_path,
                    format!(
                        "finds by \"{key}\", which \"{source_name}\"'s documents may change: \
                         the key a role finds its members by must be frozen once written"
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// The document type the leaf `leaf` of a role finds its members in.
fn leaf_source_name(leaf: &DocumentPropertyReferenceTarget) -> &str {
    if let Some(list) = leaf.as_list_element_reference() {
        return &list.document_type_name;
    }
    leaf.as_any_document_reference()
        .map(|declaration| declaration.document_type_name)
        .unwrap_or_default()
}

/// The properties the leaf `leaf` of a role reads of the document it finds: its `findBy` keys,
/// its `where` entries and, for an `inList`, the list.
fn leaf_reads(leaf: &DocumentPropertyReferenceTarget) -> Vec<&str> {
    let mut reads = Vec::new();
    if let Some(list) = leaf.as_list_element_reference() {
        reads.push(list.in_list.as_str());
        reads.extend(list.property_agreement.values().map(String::as_str));
        reads.extend(list.where_conditions.keys().map(String::as_str));
        return reads;
    }
    if let Some(declaration) = leaf.as_any_document_reference() {
        if let Some(lookup) = declaration.lookup {
            reads.extend(lookup.keys.keys().map(String::as_str));
        }
        reads.extend(declaration.property_agreement.values().map(String::as_str));
        reads.extend(declaration.where_conditions.keys().map(String::as_str));
    }
    reads
}

/// The closed roles of the contract, each with the length of the chain it is closed through:
/// 1 for a role closed by the contract owner alone, one more than the longest role it needs
/// otherwise, at most `max_depth`. A role is closed when every leaf is ([`leaf_is_closed`]);
/// one needing a cycle, or a longer chain, is open.
fn closed_roles(
    roles: &BTreeMap<String, DocumentPropertyReferenceTarget>,
    types: &BTreeMap<&str, &DocumentTypeV2>,
    max_depth: u16,
) -> BTreeMap<String, u16> {
    let mut closed: BTreeMap<String, u16> = BTreeMap::new();
    for depth in 1..=max_depth {
        let mut found = Vec::new();
        for (role, target) in roles {
            if closed.contains_key(role) {
                continue;
            }
            let all_closed = target
                .leaves_with_paths()
                .into_iter()
                .all(|(_, leaf)| leaf_is_closed(leaf, types, &closed));
            if all_closed {
                found.push(role.clone());
            }
        }
        if found.is_empty() {
            break;
        }
        for role in found {
            closed.insert(role, depth);
        }
    }
    closed
}

/// Whether the leaf `leaf` of a role is closed, `closed` being the roles known closed: its
/// source type never changes hands, every subject that may create a document of it is trusted,
/// and so is every subject that may change a property it reads, none of them a field its
/// moderators change. Trusted is the contract owner or a closed role; `$owner` and `$creator`
/// too where every create rule names the contract owner alone, who is then every document's
/// owner. A shortcut source is closed when only its contract owner creates.
fn leaf_is_closed(
    leaf: &DocumentPropertyReferenceTarget,
    types: &BTreeMap<&str, &DocumentTypeV2>,
    closed: &BTreeMap<String, u16>,
) -> bool {
    let Some(source) = types.get(leaf_source_name(leaf)) else {
        return false;
    };
    let source_ref = DocumentTypeRef::V2(source);
    if changes_hands(source_ref) {
        return false;
    }
    let reads = leaf_reads(leaf);
    if reads.iter().any(|read| {
        let top_level = read.split('.').next().unwrap_or(read);
        source.moderator_changeable_fields.contains(top_level)
    }) {
        return false;
    }
    let Some(permissions) = source_ref.permissions() else {
        // A shortcut source: its documents' owner is their creator, who is the contract owner
        // when only the contract owner creates, and the owner alone replaces them
        return shortcut_creation_is_contract_owners(source_ref);
    };
    let trusted_role =
        |subject: &PermissionSubject| subject.role().is_some_and(|role| closed.contains_key(role));
    let creates_only_contract_owner =
        permissions
            .rules_granting(DocumentAction::Create)
            .all(|(_, rule)| {
                rule.subjects
                    .iter()
                    .all(|subject| *subject == PermissionSubject::ContractOwner)
            });
    let trusted = |subject: &PermissionSubject| match subject {
        PermissionSubject::ContractOwner => true,
        PermissionSubject::Owner | PermissionSubject::Creator => creates_only_contract_owner,
        PermissionSubject::Authenticated => false,
        PermissionSubject::Role(_) => trusted_role(subject),
    };
    let creates_trusted = permissions
        .rules_granting(DocumentAction::Create)
        .all(|(_, rule)| rule.subjects.iter().all(trusted));
    if !creates_trusted {
        return false;
    }
    let replaces_trusted = || {
        permissions
            .rules_granting(DocumentAction::Replace)
            .all(|(_, rule)| rule.subjects.iter().all(trusted))
    };
    reads.iter().all(|read| {
        // The owner of a source that never changes hands is fixed; its update times, heights
        // and revision move with every replace
        if *read == OWNER_ID || system_value_is_frozen(read) {
            return true;
        }
        if read.starts_with('$') {
            return replaces_trusted();
        }
        if is_frozen(source, read) {
            return true;
        }
        let top_level = read.split('.').next().unwrap_or(read);
        changes_of(permissions, top_level, &source.moderator_changeable_fields)
            .all(|subjects| subjects.iter().all(trusted))
    })
}

/// The subjects of each replace rule of `permissions` covering the top-level property `field`.
fn changes_of<'a>(
    permissions: &'a DocumentPermissions,
    field: &'a str,
    moderator_fields: &'a BTreeSet<String>,
) -> impl Iterator<Item = &'a Vec<PermissionSubject>> + 'a {
    permissions
        .rules_granting(DocumentAction::Replace)
        .filter(move |(_, rule)| {
            rule.fields
                .as_ref()
                .is_some_and(|fields| fields.covers(field, moderator_fields))
        })
        .map(|(_, rule)| &rule.subjects)
}

/// Why a rule granting `actions` under `when` may not name an open role, `None` when it may: a
/// create alone needs no check; any other rule lists actions of one row of the owner check, and
/// its `when` is that check, or holds it as a direct child of a top-level `allOf`.
///
/// | actions | owner check |
/// |---|---|
/// | replace, update_price | `$actorId` equals `$old.$ownerId` |
/// | transfer | `$actorId` equals `$old.$ownerId`; `$ownerId` is the new owner there |
/// | delete, erase | `$actorId` equals `$ownerId`, the stored owner |
/// | purchase | refused: an owner never buys their own document |
fn owner_check_error(
    actions: &BTreeSet<DocumentAction>,
    when: Option<&PropertyConstraint>,
) -> Option<String> {
    if actions.len() == 1 && actions.contains(&DocumentAction::Create) {
        return None;
    }
    if actions.contains(&DocumentAction::Create) {
        return Some(
            "a rule naming it grants a create alone, which needs no owner check: declare the \
             other actions in a rule of their own"
                .to_string(),
        );
    }
    if actions.contains(&DocumentAction::Purchase) {
        return Some(
            "it may not be granted a purchase: the owner check would have the buyer own the \
             document already"
                .to_string(),
        );
    }
    let row = |action: &DocumentAction| match action {
        DocumentAction::Replace | DocumentAction::UpdatePrice => 0,
        DocumentAction::Transfer => 1,
        _ => 2,
    };
    let mut rows = actions.iter().map(row).collect::<BTreeSet<_>>();
    if rows.len() != 1 {
        return Some(
            "a rule naming it lists actions of one row of the owner check only (replace and \
             update_price, transfer, or delete and erase): no one check fits two"
                .to_string(),
        );
    }
    let owner = match rows.pop_first() {
        Some(2) => OWNER_ID,
        _ => STORED_OWNER_ID,
    };
    if carries_owner_check(when, owner) {
        return None;
    }
    Some(format!(
        "a rule naming it acts on the actor's own documents only: its when must be \
         {{ \"equal\": [\"$actorId\", \"{owner}\"] }}, or hold it as a direct child of a \
         top-level allOf"
    ))
}

/// Every reference of the contract `data_contract_id` consuming a document of a type of it that
/// has permissions needs that type to grant `$owner` an unconditional delete. A reference
/// naming the contract's own id is one within it.
fn validate_consumes(
    document_types: &BTreeMap<String, DocumentType>,
    types: &BTreeMap<&str, &DocumentTypeV2>,
    data_contract_id: Identifier,
) -> Result<(), DataContractError> {
    for (name, document_type) in document_types {
        for (holder, reference) in document_type.as_ref().reference_declarations() {
            let Some(target) = reference.target() else {
                continue;
            };
            for (leaf_path, leaf) in target.leaves_with_paths() {
                let Some(declaration) = leaf.as_any_document_reference() else {
                    continue;
                };
                let consumes = declaration.lookup.is_some_and(|lookup| lookup.consume);
                // A `contractId` naming this contract is a reference within it
                let in_contract = declaration
                    .contract_id
                    .is_none_or(|contract_id| contract_id == data_contract_id);
                if !consumes || !in_contract {
                    continue;
                }
                let Some(consumed) = types.get(declaration.document_type_name) else {
                    continue;
                };
                let Some(permissions) = &consumed.permissions else {
                    continue;
                };
                let owner_deletes_unconditionally = permissions
                    .rules_granting(DocumentAction::Delete)
                    .any(|(_, rule)| rule.names(&PermissionSubject::Owner) && rule.when.is_none());
                if !owner_deletes_unconditionally {
                    let at = if leaf_path.is_empty() {
                        String::new()
                    } else {
                        format!(" {leaf_path}")
                    };
                    return Err(DataContractError::InvalidContractStructure(format!(
                        "document type \"{name}\" {}{at} consumes a document of \"{}\", which \
                         has permissions but grants $owner no unconditional delete: a consume \
                         deletes as the owner would, with no decision of its own",
                        holder.describe(),
                        declaration.document_type_name
                    )));
                }
            }
        }
    }
    Ok(())
}

/// The commitment an `ownerRefersTo` or `creatorRefersTo` beside permissions finds is of a type
/// of the contract whose documents never change hands.
fn validate_commitment_targets(
    types: &BTreeMap<&str, &DocumentTypeV2>,
) -> Result<(), DataContractError> {
    for (name, document_type) in types {
        if document_type.permissions.is_none() {
            continue;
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
            for (leaf_path, leaf) in target.leaves_with_paths() {
                let Some(declaration) = leaf.as_any_document_reference() else {
                    continue;
                };
                let found = types.get(declaration.document_type_name);
                let never_changes_hands =
                    found.is_some_and(|found| !changes_hands(DocumentTypeRef::V2(found)));
                if !never_changes_hands {
                    let at = if leaf_path.is_empty() {
                        String::new()
                    } else {
                        format!(" {leaf_path}")
                    };
                    return Err(DataContractError::InvalidContractStructure(format!(
                        "document type \"{name}\" permissions is declared beside \
                         {keyword}{at}, which finds a commitment of \"{}\", whose documents may \
                         change hands: a commitment's type never transfers or trades",
                        declaration.document_type_name
                    )));
                }
            }
        }
    }
    Ok(())
}
