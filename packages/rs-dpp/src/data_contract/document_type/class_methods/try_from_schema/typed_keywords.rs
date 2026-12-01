//! The keywords of a document type read from its typed definition, each as the stage that
//! applies it takes it.
//!
//! A function here stands where a reader of the schema stands in the parse
//! (`parse_index_only_keyword` and the rest of `common`), for a document type built from its
//! definition. A reader of the schema checks the shape of what it reads and then says what it
//! found; the definition holds a keyword at the type of its value, so a function here has no
//! shape to check and can not fail, and says what the reader would have found in the schema
//! the definition writes back. The tests of `try_from_definition` hold each to its reader.

use crate::data_contract::document_type::definition::v0::abilities::{CanBeDeleted, DeletionMode};
use crate::data_contract::document_type::definition::DocumentTypeDefinitionV0;
use std::collections::BTreeSet;

/// `indexOnly`, `false` when left out: what `parse_index_only_keyword` reads.
pub(super) fn index_only(definition: &DocumentTypeDefinitionV0) -> bool {
    definition.index_only.unwrap_or(false)
}

/// `entryPayload`, empty when left out: what `parse_property_name_list_keyword` reads.
pub(super) fn entry_payload(definition: &DocumentTypeDefinitionV0) -> BTreeSet<String> {
    definition.entry_payload.iter().flatten().cloned().collect()
}

/// `ttl`: what `parse_seconds_keyword` reads.
pub(super) fn ttl(definition: &DocumentTypeDefinitionV0) -> Option<u32> {
    definition.ttl
}

/// Whether `canBeDeleted` is `"onlyWhenConsumed"`: what
/// `parse_can_be_deleted_only_when_consumed_keyword` reads.
pub(super) fn deleted_only_when_consumed(definition: &DocumentTypeDefinitionV0) -> bool {
    matches!(
        definition.can_be_deleted,
        Some(CanBeDeleted::Mode(DeletionMode::OnlyWhenConsumed))
    )
}

/// `canBeErased`, `false` when left out: what `parse_can_be_erased_keyword` reads.
pub(super) fn can_be_erased(definition: &DocumentTypeDefinitionV0) -> bool {
    definition.can_be_erased.unwrap_or(false)
}
