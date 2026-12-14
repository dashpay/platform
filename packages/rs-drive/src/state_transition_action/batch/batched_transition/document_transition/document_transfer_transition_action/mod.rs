mod v0;

use derive_more::From;
use dpp::data_contract::document_type::property_constraints::{
    AggregateRead, StoredSystemValues,
};
use crate::state_transition_action::batch::batched_transition::document_transition::property_constraint_reads::PropertyConstraintReads;
use dpp::document::{Document, DocumentV0Setters};
use std::collections::BTreeMap;

use dpp::platform_value::Identifier;
use dpp::ProtocolError;
pub use v0::*;

use crate::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionAction;
use dpp::version::PlatformVersion;

/// transformer
pub mod transformer;

/// action
#[derive(Debug, Clone, From)]
pub enum DocumentTransferTransitionAction {
    /// v0
    V0(DocumentTransferTransitionActionV0),
}

impl DocumentTransferTransitionActionAccessorsV0 for DocumentTransferTransitionAction {
    fn base(&self) -> &DocumentBaseTransitionAction {
        match self {
            DocumentTransferTransitionAction::V0(v0) => &v0.base,
        }
    }

    fn base_owned(self) -> DocumentBaseTransitionAction {
        match self {
            DocumentTransferTransitionAction::V0(v0) => v0.base,
        }
    }

    fn document(&self) -> &Document {
        match self {
            DocumentTransferTransitionAction::V0(v0) => &v0.document,
        }
    }

    fn document_owned(self) -> Document {
        match self {
            DocumentTransferTransitionAction::V0(v0) => v0.document,
        }
    }

    fn property_constraint_aggregates(&self) -> &BTreeMap<AggregateRead, i128> {
        match self {
            DocumentTransferTransitionAction::V0(v0) => {
                PropertyConstraintReads::aggregates_of(&v0.property_constraint_reads)
            }
        }
    }

    fn set_property_constraint_aggregates(&mut self, aggregates: BTreeMap<AggregateRead, i128>) {
        match self {
            DocumentTransferTransitionAction::V0(v0) => PropertyConstraintReads::set_aggregates(
                &mut v0.property_constraint_reads,
                aggregates,
            ),
        }
    }

    fn stored_system_values(&self) -> Option<&StoredSystemValues> {
        match self {
            DocumentTransferTransitionAction::V0(v0) => {
                PropertyConstraintReads::stored_system_values_of(&v0.property_constraint_reads)
            }
        }
    }

    fn set_stored_system_values(&mut self, values: StoredSystemValues) {
        match self {
            DocumentTransferTransitionAction::V0(v0) => {
                PropertyConstraintReads::set_stored_system_values(
                    &mut v0.property_constraint_reads,
                    values,
                )
            }
        }
    }

    fn stored_document(&self) -> Option<&Document> {
        match self {
            DocumentTransferTransitionAction::V0(v0) => v0.stored_document.as_deref(),
        }
    }

    fn set_stored_document(&mut self, stored_document: Document) {
        match self {
            DocumentTransferTransitionAction::V0(v0) => {
                v0.stored_document = Some(Box::new(stored_document))
            }
        }
    }

    fn set_editor_id(&mut self, editor_id: Option<Identifier>) {
        match self {
            DocumentTransferTransitionAction::V0(v0) => v0.document.set_editor_id(editor_id),
        }
    }
}

/// document from transfer transition
pub trait DocumentFromTransferTransitionAction {
    /// Attempts to create a new `Document` from the given `DocumentTransferTransitionAction` reference and `owner_id`.
    ///
    /// # Arguments
    ///
    /// * `value` - A reference to the `DocumentTransferTransitionAction` containing information about the document being transferred.
    /// * `owner_id` - The `Identifier` of the document's owner.
    ///
    /// # Returns
    ///
    /// * `Result<Self, ProtocolError>` - A new `Document` object if successful, otherwise a `ProtocolError`.
    fn try_from_transfer_transition_action(
        document_transfer_transition_action: &DocumentTransferTransitionAction,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError>
    where
        Self: Sized;
    /// Attempts to create a new `Document` from the given `DocumentTransferTransitionAction` instance and `owner_id`.
    ///
    /// # Arguments
    ///
    /// * `value` - A `DocumentTransferTransitionAction` instance containing information about the document being transferred.
    /// * `owner_id` - The `Identifier` of the document's owner.
    ///
    /// # Returns
    ///
    /// * `Result<Self, ProtocolError>` - A new `Document` object if successful, otherwise a `ProtocolError`.
    fn try_from_owned_transfer_transition_action(
        document_transfer_transition_action: DocumentTransferTransitionAction,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError>
    where
        Self: Sized;
}
