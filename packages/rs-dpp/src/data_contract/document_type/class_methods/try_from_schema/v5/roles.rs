//! The shared roles of a contract (`config.roles`), as a document type naming one reads it.
//!
//! A role is declared in the grammar a document type's `ownerRefersTo` takes, limited to what
//! an identity can be found by in the same contract: a `permanentDocument` or
//! `deletableDocument` found by `findBy` through a unique index, a `permanentDocument` with
//! `inList`, or an `anyOf` or `allOf` of those. The acting identity is `"."`, the only way a
//! role names it. A role keyed on the document's owner would admit any writer whenever the
//! owner is a member, so `"$ownerId"` and `"$creatorId"` are refused as `findBy` sources and as
//! `where` bounds; a role is a lookup, so it neither consumes nor ages what it finds, and holds
//! no function, which would make it a commitment.
//!
//! Every value a role reads of the acted-on document (a `findBy` source, a `where` bound, the
//! `$id` of an `inList`'s document) must be required, frozen once written and not a field its
//! moderators change: the role reads the stored document after a create, and a grantee must not
//! be able to repoint it in one write and qualify in the next.

use super::{is_frozen, may_be_absent};
use crate::data_contract::document_type::class_methods::try_from_schema::{
    apply_property_reference, dynamic_reference,
};
use crate::data_contract::document_type::permissions::ACTOR_ID;
use crate::data_contract::document_type::property::{
    DocumentPropertyReferenceTarget, DocumentPropertyType, DocumentReferenceDeclaration,
    LookupKeySource, WhereBoundRead,
};
use crate::data_contract::document_type::v2::DocumentTypeV2;
use crate::data_contract::document_type::{property_names, DocumentTypeRef};
use crate::data_contract::errors::DataContractError;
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

/// Whether `name` can name a role: a letter, then up to 63 letters, digits, underscores or
/// hyphens.
pub(super) fn is_role_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    let starts_with_letter = bytes.next().is_some_and(|byte| byte.is_ascii_alphabetic());
    starts_with_letter
        && name.len() <= MAX_ROLE_NAME_LENGTH
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// The role `role` declared as `declaration`, read in the role grammar, without the declaring
/// type: what its leaves find, and how. The refusal is the rest of a message naming the role.
pub(super) fn parse_role_target(
    declaration: &Value,
    platform_version: &PlatformVersion,
) -> Result<DocumentPropertyReferenceTarget, String> {
    dynamic_reference::refuse_dynamic_target(Some(declaration), "in a role")
        .map_err(refusal_message)?;
    if !matches!(declaration, Value::Map(_)) {
        return Err(
            "must be declared as an object, in the grammar ownerRefersTo takes".to_string(),
        );
    }
    let inner_properties = BTreeMap::from([(property_names::REFERS_TO.to_string(), declaration)]);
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
    for (leaf_path, leaf) in target.leaves_with_paths() {
        let at = if leaf_path.is_empty() {
            String::new()
        } else {
            format!(" at {leaf_path}")
        };
        let refusal = leaf_refusal(leaf);
        if let Some(refusal) = refusal {
            return Err(format!("{at} {refusal}").trim_start().to_string());
        }
    }
    Ok(target)
}

/// The role `declaration` as the role grammar reads it, what a contract update compares the
/// roles it keeps by, so that the order of a declaration's keys or the integer type of a value
/// makes no difference; `None` for a declaration the grammar refuses.
pub(in crate::data_contract) fn parsed_role_declaration(
    declaration: &Value,
    platform_version: &PlatformVersion,
) -> Option<DocumentPropertyReferenceTarget> {
    parse_role_target(declaration, platform_version).ok()
}

/// Why the leaf `leaf` of a role is not one a role takes, `None` when it is.
fn leaf_refusal(leaf: &DocumentPropertyReferenceTarget) -> Option<String> {
    let declaration: DocumentReferenceDeclaration = match leaf {
        DocumentPropertyReferenceTarget::PermanentDocumentLookup { .. }
        | DocumentPropertyReferenceTarget::DeletableDocumentLookup { .. } => {
            leaf.as_any_document_reference()?
        }
        DocumentPropertyReferenceTarget::ListElement(list) => {
            if list.contract_id.is_some() {
                return Some(
                    "finds its list in another contract: a role reads the contract's own \
                     document types"
                        .to_string(),
                );
            }
            return writer_bound(&list.property_agreement, &list.where_conditions);
        }
        _ => {
            return Some(
                "is not one a role takes: a permanentDocument or deletableDocument found by \
                 findBy, or a permanentDocument with inList"
                    .to_string(),
            )
        }
    };
    if declaration.contract_id.is_some() {
        return Some(
            "finds a document of another contract: a role reads the contract's own document \
             types"
                .to_string(),
        );
    }
    let lookup = declaration.lookup?;
    for (index_property, source) in &lookup.keys {
        match source {
            LookupKeySource::ReferenceValue | LookupKeySource::Property(_) => {}
            LookupKeySource::OwnerId => {
                return Some(format!(
                    "takes findBy \"{index_property}\" from \"$ownerId\": a role finds the \
                     acting identity, \".\", and one keyed on the document's owner would admit \
                     any writer whenever the owner is a member"
                ))
            }
            LookupKeySource::Hash(_) => {
                return Some(format!(
                    "computes findBy \"{index_property}\" with a function: a role is a lookup \
                     of the acting identity, not a commitment"
                ))
            }
        }
    }
    if lookup.consume || lookup.minimum_age_blocks.is_some() || lookup.choose_first.is_some() {
        return Some(
            "declares consume or constraints: a role only looks up what it finds".to_string(),
        );
    }
    writer_bound(declaration.property_agreement, declaration.where_conditions)
}

/// Why a role's `where` reads the document's owner or creator, `None` when it reads neither.
fn writer_bound(
    property_agreement: &BTreeMap<String, String>,
    where_conditions: &BTreeMap<
        String,
        crate::data_contract::document_type::property::WhereCondition,
    >,
) -> Option<String> {
    if let Some(referring) = property_agreement
        .keys()
        .find(|referring| referring.starts_with('$'))
    {
        return Some(format!(
            "binds a where entry to \"{referring}\": a role finds the acting identity, \".\", \
             and one bound to the document's owner or creator would admit any writer whenever \
             they qualify"
        ));
    }
    for (referenced, condition) in where_conditions {
        match condition.bound_read() {
            Some(WhereBoundRead::Writer) => {
                return Some(format!(
                    "bounds where \"{referenced}\" by \"$ownerId\": a role finds the acting \
                     identity, and one bounded by the document's owner would admit any writer \
                     whenever the owner qualifies"
                ))
            }
            Some(WhereBoundRead::System(property)) => {
                return Some(format!(
                    "bounds where \"{referenced}\" by {}: a role bounds by a property of the \
                     acted-on document, which is frozen once written",
                    property.name()
                ))
            }
            Some(WhereBoundRead::Property(_)) | None => {}
        }
    }
    None
}

/// Why the role `target` breaks the limits on reference expressions, `None` when it keeps
/// them: at most `max_reference_expression_depth` combinators on any path to a leaf, and at
/// most `max_reference_operands` operands in a list.
pub(super) fn expression_limits_error(
    target: &DocumentPropertyReferenceTarget,
    platform_version: &PlatformVersion,
) -> Option<String> {
    fn walk(
        target: &DocumentPropertyReferenceTarget,
        depth: u16,
        max_depth: u16,
        max_operands: u16,
    ) -> Option<String> {
        let (_, operands) = target.combinator()?;
        let depth = depth.saturating_add(1);
        if depth > max_depth {
            return Some(format!(
                "nests more than {max_depth} anyOf or allOf on a path to a leaf"
            ));
        }
        if operands.operands().len() > usize::from(max_operands) {
            return Some(format!(
                "lists more than {max_operands} operands in one anyOf or allOf"
            ));
        }
        operands
            .operands()
            .iter()
            .find_map(|operand| walk(operand, depth, max_depth, max_operands))
    }
    let limits = &platform_version.system_limits;
    walk(
        target,
        0,
        limits.max_reference_expression_depth,
        limits.max_reference_operands,
    )
}

/// The role `role`, declared as `declaration`, as the document type `declaring`, named
/// `type_name`, reads it: its target ([`parse_role_target`]), every value it reads of the
/// acted-on document a stored, required single value of the type, frozen once written and not
/// a field the type's moderators change.
pub(super) fn parse_role(
    declaring: &DocumentTypeV2,
    type_name: &str,
    role: &str,
    declaration: &Value,
    platform_version: &PlatformVersion,
) -> Result<DocumentPropertyReferenceTarget, DataContractError> {
    let error = |message: String| {
        DataContractError::InvalidContractStructure(format!(
            "document type \"{type_name}\" names the role \"@{role}\", which {message}"
        ))
    };
    let target = parse_role_target(declaration, platform_version).map_err(error)?;
    let declaring_ref = DocumentTypeRef::V2(declaring);
    for (leaf_path, leaf) in target.leaves_with_paths() {
        let at = if leaf_path.is_empty() {
            String::new()
        } else {
            format!(" at {leaf_path}")
        };
        let mut reads: Vec<&str> = Vec::new();
        if let Some(list) = leaf.as_list_element_reference() {
            if let Some(reason) = list.referring_side_error(declaring_ref) {
                return Err(error(
                    format!("{at} inList: {reason}").trim_start().to_string(),
                ));
            }
            reads.extend(list.property_agreement.keys().map(String::as_str));
            reads.extend(list.where_conditions.values().filter_map(|condition| {
                match condition.bound_read() {
                    Some(WhereBoundRead::Property(path)) => Some(path),
                    _ => None,
                }
            }));
        } else if let Some(declaration) = leaf.as_any_document_reference() {
            if let Some(lookup) = declaration.lookup {
                if let Some(reason) = lookup.referring_side_error(declaring_ref, ACTOR_ID) {
                    return Err(error(
                        format!("{at} findBy: {reason}").trim_start().to_string(),
                    ));
                }
                reads.extend(lookup.referring_properties());
            }
            reads.extend(declaration.property_agreement.keys().map(String::as_str));
            reads.extend(
                declaration
                    .where_conditions
                    .values()
                    .filter_map(|condition| match condition.bound_read() {
                        Some(WhereBoundRead::Property(path)) => Some(path),
                        _ => None,
                    }),
            );
        }
        for path in reads {
            if !declaring.flattened_properties.contains_key(path) {
                return Err(error(
                    format!("{at} reads \"{path}\", which is no property of the type")
                        .trim_start()
                        .to_string(),
                ));
            }
            if may_be_absent(declaring, path) {
                return Err(error(
                    format!(
                        "{at} reads \"{path}\", which the type does not require, with every \
                     object around it: the role reads it of every document it judges"
                    )
                    .trim_start()
                    .to_string(),
                ));
            }
            if !is_frozen(declaring, path) {
                return Err(error(
                    format!(
                        "{at} reads \"{path}\", which the type's documents may change: a value a \
                     role reads of the document must be frozen once written (immutable without \
                     a condition), or a grantee could repoint the role"
                    )
                    .trim_start()
                    .to_string(),
                ));
            }
            let top_level = path.split('.').next().unwrap_or(path);
            if declaring.moderator_changeable_fields.contains(top_level) {
                return Err(error(
                    format!(
                    "{at} reads \"{path}\", which the type's moderators change: no role reads a \
                     moderator's field"
                )
                    .trim_start()
                    .to_string(),
                ));
            }
        }
    }
    Ok(target)
}
