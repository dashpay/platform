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

/// A replace or a price update of `document` signed by `signer_id`, written in its owner's name
/// ([`written_in_the_owners_name`]).
///
/// The owner's own write names the owner the storage holder, whoever `storage_holder_id` says
/// held the storage until then, as on a document type without permissions: the owner pays for
/// the bytes it adds, so their refund is the owner's and not that of the contract owner who
/// sponsored the document. A write by any other identity leaves the storage with whoever holds
/// it.
pub(super) fn signed_in_the_owners_name<'a>(
    document: Document,
    signer_id: Identifier,
    storage_holder_id: Option<Identifier>,
    epoch: &Epoch,
) -> OwnedDocumentInfo<'a> {
    let storage_holder_id = storage_holder_id.filter(|_| signer_id != document.owner_id());
    written_in_the_owners_name(document, storage_holder_id, epoch)
}
