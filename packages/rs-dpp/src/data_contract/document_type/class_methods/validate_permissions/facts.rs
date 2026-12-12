//! What the registration checks of document permissions read of a document type, shared by
//! the checks of a type's rules and the judgments of a role leaf.

use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
use crate::data_contract::document_type::v2::DocumentTypeV2;
use crate::data_contract::document_type::DocumentTypeRef;
use crate::document::property_names::{CREATED_AT, CREATOR_ID, ID};
use crate::document::transfer::Transferable;
use crate::nft::TradeMode;

/// Whether the type's documents can change hands: transferred or traded.
pub(in crate::data_contract::document_type::class_methods::validate_permissions) fn changes_hands(
    document_type: DocumentTypeRef,
) -> bool {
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

/// Whether the top-level property of `path` is frozen once written on `document_type`: the
/// type's documents are never replaced, or `immutable` lists it without a condition.
pub(in crate::data_contract::document_type::class_methods::validate_permissions) fn is_frozen(
    document_type: &DocumentTypeV2,
    path: &str,
) -> bool {
    let top_level = path.split('.').next().unwrap_or(path);
    !document_type.documents_mutable || document_type.immutable_fields.contains(top_level)
}
