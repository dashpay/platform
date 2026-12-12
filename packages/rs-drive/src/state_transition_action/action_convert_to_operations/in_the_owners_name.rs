//! A document written in its owner's name by whoever signs the write: a moderator's change of
//! the fields the type keeps for its moderators, and a replace or a price update a document
//! type's permissions grant to another identity.

use crate::util::object_size_info::DocumentInfo::DocumentOwnedInfo;
use crate::util::object_size_info::OwnedDocumentInfo;
use crate::util::storage_flags::StorageFlags;
use dpp::block::epoch::Epoch;
use dpp::document::{Document, DocumentV0Getters};
use dpp::identifier::Identifier;
use std::borrow::Cow;

/// `document` as written in its owner's name, whoever signs: its owner keys its `$ownerId`
/// index paths, and its storage flags name `storage_holder_id`, whoever holds its storage, or
/// else its owner. So the write hands the document to nobody: the signer pays for the bytes
/// it adds, and a refund of the document's storage stays with whoever it was due to.
pub(super) fn written_in_the_owners_name<'a>(
    document: Document,
    storage_holder_id: Option<Identifier>,
    epoch: &Epoch,
) -> OwnedDocumentInfo<'a> {
    let owner_id = document.owner_id();
    let storage_flags = StorageFlags::new_single_epoch(
        epoch.index,
        Some(storage_holder_id.unwrap_or(owner_id).to_buffer()),
    );
    OwnedDocumentInfo {
        document_info: DocumentOwnedInfo((document, Some(Cow::Owned(storage_flags)))),
        owner_id: Some(owner_id.to_buffer()),
    }
}
