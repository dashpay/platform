//! A shared role as a document type naming it reads it ([`parse_role`]).

use super::{may_be_absent, required_property_is_frozen};
use crate::data_contract::document_type::class_methods::compile_role::{
    located, role_target_refusal,
};
use crate::data_contract::document_type::permissions::{RoleLeaf, RoleTarget, ACTOR_ID};
use crate::data_contract::document_type::property::{
    is_transient, DocumentReferenceLookup, LookupKeySource, WhereBoundRead,
};
use crate::data_contract::document_type::v2::DocumentTypeV2;
use crate::data_contract::document_type::DocumentTypeRef;
use crate::data_contract::errors::DataContractError;

/// `lookup`, a role's, as the referring-side rules of a lookup read it: evaluated for the
/// actor, which stands where the reference's own value does, as an `ownerRefersTo`'s lookup is
/// evaluated for the owner.
fn as_evaluated_for_the_actor(lookup: &DocumentReferenceLookup) -> DocumentReferenceLookup {
    let mut lookup = lookup.clone();
    for source in lookup.keys.values_mut() {
        if *source == LookupKeySource::ActorId {
            *source = LookupKeySource::ReferenceValue;
        }
    }
    lookup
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
                .filter(|referring| *referring != ACTOR_ID),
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

/// Checks the role `role`, `target` as
/// [`compile_role`](crate::data_contract::document_type::class_methods::compile_role) compiles
/// it, as the document type `declaring`, named `type_name`, reads it: a role registration takes
/// ([`role_target_refusal`]); every value it reads of the acted-on document a stored (not
/// transient), required single value of the type, frozen once written and not under a field the
/// type's moderators change; the id property of a by-id leaf an identifier; a creation time a
/// `where` bounds by one the type records. The caller keeps `target` once it is judged.
pub(in crate::data_contract::document_type::class_methods::try_from_schema) fn parse_role(
    declaring: &DocumentTypeV2,
    type_name: &str,
    role: &str,
    target: &RoleTarget,
) -> Result<(), DataContractError> {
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
                    if let Some(reason) = as_evaluated_for_the_actor(lookup)
                        .referring_side_error(declaring_ref, ACTOR_ID)
                    {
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
            if !required_property_is_frozen(declaring, path) {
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
    Ok(())
}
