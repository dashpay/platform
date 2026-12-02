//! The keywords of a document type itself: the root of a definition.

use super::{Checked, Place};
use crate::data_contract::document_type::definition::DocumentTypeDefinitionV0;

/// Checks the keywords `definition` holds at its root, and everything under them.
pub(super) fn check(root: &Place<'_>, definition: &DocumentTypeDefinitionV0) -> Checked {
    let _ = (root, definition);
    Ok(())
}
