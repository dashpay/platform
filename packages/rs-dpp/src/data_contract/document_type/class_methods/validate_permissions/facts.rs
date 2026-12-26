//! What the registration checks of document permissions read of a document type, shared by
//! the checks of a type's rules and the judgments of a role leaf.

use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
use crate::data_contract::document_type::property::reference_lookup::{
    clearable_once_its_document_is_deleted, schema_property_is_fixed_once_written,
};
use crate::data_contract::document_type::property::{
    names_the_writer, DocumentPropertyReferenceTarget, LookupKeySource,
};
use crate::data_contract::document_type::v2::DocumentTypeV2;
use crate::data_contract::document_type::DocumentTypeRef;
use crate::document::property_names::{CREATED_AT, CREATOR_ID, ID, OWNER_ID};
use crate::document::transfer::Transferable;
use crate::nft::TradeMode;
use platform_value::Identifier;

/// Whether the type's documents can change hands: transferred or traded.
pub(in crate::data_contract) fn changes_hands(document_type: DocumentTypeRef) -> bool {
    document_type.documents_transferable() != Transferable::Never
        || document_type.trade_mode() != TradeMode::None
}

/// Whether the system value `name` of a document is fixed once the document is written: its
/// id, its creator and the times and heights of its creation.
pub(in crate::data_contract::document_type::class_methods::validate_permissions) fn system_value_is_frozen(
    name: &str,
) -> bool {
    matches!(name, ID | CREATOR_ID) || name.starts_with(CREATED_AT)
}

/// [`source_is_frozen`] of a type of the third structure.
pub(in crate::data_contract::document_type::class_methods::validate_permissions) fn is_frozen(
    document_type: &DocumentTypeV2,
    path: &str,
) -> bool {
    source_is_frozen(DocumentTypeRef::V2(document_type), path)
}

/// Whether the top-level property of `path` is frozen once written on `source`: the type's
/// documents are never replaced, or `immutable` lists it without a condition, and no replace may
/// clear it, as one may an optional `deletableDocument` reference. A property one may clear is
/// read as any other that changes: who may replace it decides whether a role reading it is
/// closed. A field the type's moderators change is never frozen.
pub(in crate::data_contract::document_type::class_methods::validate_permissions) fn source_is_frozen(
    source: DocumentTypeRef,
    path: &str,
) -> bool {
    schema_property_is_fixed_once_written(source, path)
        && !clearable_once_its_document_is_deleted(source, path)
}

/// Why `leaf`, a leaf of an `ownerRefersTo` or `creatorRefersTo` of a type of the contract
/// `data_contract_id`, is in membership form, `None` when it is in commitment form as far as
/// the declaring type can tell: a document lookup whose `findBy` holds a function reading a
/// property of the referring document, finding a document of the writer's own (a `findBy` or
/// `where` entry `"$ownerId": "$ownerId"`), in the contract `data_contract_id` (a `contractId`
/// naming it is a reference within it). A membership leaf answers who writes; a commitment leaf
/// binds the content. Read by the registration checks of a type with permissions, which refuse
/// a membership leaf beside them, and by the access view of a shortcut type, which maps one to a
/// role.
pub(in crate::data_contract) fn writer_reference_leaf_membership(
    leaf: &DocumentPropertyReferenceTarget,
    data_contract_id: Identifier,
) -> Option<&'static str> {
    match leaf.as_any_document_reference() {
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
    }
}
