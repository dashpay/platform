use dpp::consensus::ConsensusError;
use dpp::document::property_names::PRICE;
use dpp::fee::Credits;
mod v0;
mod v1;
mod v2;

use dpp::data_contract::document_type::property_constraints::{
    AggregateRead, StoredSystemValues,
};
use crate::state_transition_action::batch::batched_transition::document_transition::property_constraint_reads::PropertyConstraintReads;
use std::collections::{BTreeMap, BTreeSet};

use derive_more::From;

use dpp::document::Document;
use dpp::identity::TimestampMillis;
use dpp::platform_value::{Identifier, Value};
use dpp::prelude::{BlockHeight, CoreBlockHeight, Revision};
use dpp::ProtocolError;
pub use v0::*;
pub use v1::*;
pub use v2::*;

use crate::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionAction;
use dpp::version::PlatformVersion;

/// transformer
pub mod transformer;

/// action
#[derive(Debug, Clone, From)]
pub enum DocumentReplaceTransitionAction {
    /// v0
    V0(DocumentReplaceTransitionActionV0),
}

impl DocumentReplaceTransitionActionAccessorsV0 for DocumentReplaceTransitionAction {
    fn base(&self) -> &DocumentBaseTransitionAction {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => &v0.base,
        }
    }

    fn base_owned(self) -> DocumentBaseTransitionAction {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => v0.base,
        }
    }

    fn revision(&self) -> Revision {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => v0.revision,
        }
    }

    fn created_at(&self) -> Option<TimestampMillis> {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => v0.created_at,
        }
    }

    fn updated_at(&self) -> Option<TimestampMillis> {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => v0.updated_at,
        }
    }

    fn transferred_at(&self) -> Option<TimestampMillis> {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => v0.transferred_at,
        }
    }

    /// Returns the block height at which the document was created.
    fn created_at_block_height(&self) -> Option<BlockHeight> {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => v0.created_at_block_height,
        }
    }

    /// Returns the block height at which the document was last updated.
    fn updated_at_block_height(&self) -> Option<BlockHeight> {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => v0.updated_at_block_height,
        }
    }

    fn transferred_at_block_height(&self) -> Option<BlockHeight> {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => v0.transferred_at_block_height,
        }
    }

    /// Returns the core block height at which the document was created.
    fn created_at_core_block_height(&self) -> Option<CoreBlockHeight> {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => v0.created_at_core_block_height,
        }
    }

    /// Returns the core block height at which the document was last updated.
    fn updated_at_core_block_height(&self) -> Option<CoreBlockHeight> {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => v0.updated_at_core_block_height,
        }
    }

    fn transferred_at_core_block_height(&self) -> Option<CoreBlockHeight> {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => v0.transferred_at_core_block_height,
        }
    }

    fn data(&self) -> &BTreeMap<String, Value> {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => &v0.data,
        }
    }

    fn changed_data_fields(&self) -> &BTreeSet<String> {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => &v0.changed_data_fields,
        }
    }

    fn removed_identifier_fields(&self) -> &BTreeMap<String, Identifier> {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => &v0.removed_identifier_fields,
        }
    }

    fn stored_changed_values(&self) -> &BTreeMap<String, Value> {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => &v0.stored_changed_values,
        }
    }

    fn data_owned(self) -> BTreeMap<String, Value> {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => v0.data,
        }
    }

    fn creator_id(&self) -> Option<Identifier> {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => v0.creator_id,
        }
    }

    fn moderated_at(&self) -> Option<TimestampMillis> {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => v0.moderated_at,
        }
    }

    fn moderated_by(&self) -> Option<Identifier> {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => v0.moderated_by,
        }
    }

    fn editor_id(&self) -> Option<Identifier> {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => v0.editor_id,
        }
    }

    fn set_editor_id(&mut self, editor_id: Option<Identifier>) {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => v0.editor_id = editor_id,
        }
    }

    fn set_moderated(&mut self, moderated_at: TimestampMillis, moderator: Identifier) {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => {
                v0.moderated_at = Some(moderated_at);
                v0.moderated_by = Some(moderator);
            }
        }
    }

    fn property_constraint_aggregates(&self) -> &BTreeMap<AggregateRead, i128> {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => {
                PropertyConstraintReads::aggregates_of(&v0.property_constraint_reads)
            }
        }
    }

    fn set_property_constraint_aggregates(&mut self, aggregates: BTreeMap<AggregateRead, i128>) {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => PropertyConstraintReads::set_aggregates(
                &mut v0.property_constraint_reads,
                aggregates,
            ),
        }
    }

    fn stored_system_values(&self) -> Option<&StoredSystemValues> {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => {
                PropertyConstraintReads::stored_system_values_of(&v0.property_constraint_reads)
            }
        }
    }

    fn set_stored_system_values(&mut self, values: StoredSystemValues) {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => {
                PropertyConstraintReads::set_stored_system_values(
                    &mut v0.property_constraint_reads,
                    values,
                )
            }
        }
    }

    fn stored_owner_id(&self) -> Option<Identifier> {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => v0.stored_owner_id,
        }
    }

    fn storage_holder_id(&self) -> Option<Identifier> {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => v0.storage_holder_id,
        }
    }

    fn bar(&self) -> Option<&ConsensusError> {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => v0.bar.as_ref(),
        }
    }

    fn set_bar(&mut self, bar: ConsensusError) {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => v0.bar = Some(bar),
        }
    }

    fn judged(&self) -> Option<&JudgedReplace> {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => v0.judged.as_deref(),
        }
    }

    fn set_judged(&mut self, judged: JudgedReplace) {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => v0.judged = Some(Box::new(judged)),
        }
    }

    fn keep_price(&mut self, price: Credits) {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => {
                v0.data.insert(PRICE.to_string(), Value::U64(price));
            }
        }
    }

    fn set_written_in_the_name_of(
        &mut self,
        stored_owner_id: Identifier,
        storage_holder_id: Option<Identifier>,
    ) {
        match self {
            DocumentReplaceTransitionAction::V0(v0) => {
                v0.stored_owner_id = Some(stored_owner_id);
                v0.storage_holder_id = storage_holder_id;
            }
        }
    }
}

/// document from replace transition
pub trait DocumentFromReplaceTransitionAction {
    /// Attempts to create a new `Document` from the given `DocumentReplaceTransitionAction` reference and `owner_id`.
    ///
    /// # Arguments
    ///
    /// * `value` - A reference to the `DocumentReplaceTransitionAction` containing information about the document being replaced.
    /// * `owner_id` - The `Identifier` of the document's owner.
    ///
    /// # Returns
    ///
    /// * `Result<Self, ProtocolError>` - A new `Document` object if successful, otherwise a `ProtocolError`.
    fn try_from_replace_transition_action(
        document_replace_transition_action: &DocumentReplaceTransitionAction,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError>
    where
        Self: Sized;
    /// Attempts to create a new `Document` from the given `DocumentReplaceTransitionAction` instance and `owner_id`.
    ///
    /// # Arguments
    ///
    /// * `value` - A `DocumentReplaceTransitionAction` instance containing information about the document being replaced.
    /// * `owner_id` - The `Identifier` of the document's owner.
    ///
    /// # Returns
    ///
    /// * `Result<Self, ProtocolError>` - A new `Document` object if successful, otherwise a `ProtocolError`.
    fn try_from_owned_replace_transition_action(
        document_replace_transition_action: DocumentReplaceTransitionAction,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError>
    where
        Self: Sized;
}

impl DocumentFromReplaceTransitionAction for Document {
    fn try_from_replace_transition_action(
        document_replace_transition_action: &DocumentReplaceTransitionAction,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        match document_replace_transition_action {
            DocumentReplaceTransitionAction::V0(v0) => {
                match platform_version
                    .drive
                    .methods
                    .state_transitions
                    .document_from_action
                    .document_from_replace_transition_action
                {
                    0 => {
                        Self::try_from_replace_transition_action_v0(v0, owner_id, platform_version)
                    }
                    1 => {
                        Self::try_from_replace_transition_action_v1(v0, owner_id, platform_version)
                    }
                    2 => {
                        Self::try_from_replace_transition_action_v2(v0, owner_id, platform_version)
                    }
                    version => Err(ProtocolError::UnknownVersionMismatch {
                        method: "Document::try_from_replace_transition_action".to_string(),
                        known_versions: vec![0, 1, 2],
                        received: version,
                    }),
                }
            }
        }
    }

    fn try_from_owned_replace_transition_action(
        document_replace_transition_action: DocumentReplaceTransitionAction,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        match document_replace_transition_action {
            DocumentReplaceTransitionAction::V0(v0) => {
                match platform_version
                    .drive
                    .methods
                    .state_transitions
                    .document_from_action
                    .document_from_replace_transition_action
                {
                    0 => Self::try_from_owned_replace_transition_action_v0(
                        v0,
                        owner_id,
                        platform_version,
                    ),
                    1 => Self::try_from_owned_replace_transition_action_v1(
                        v0,
                        owner_id,
                        platform_version,
                    ),
                    2 => Self::try_from_owned_replace_transition_action_v2(
                        v0,
                        owner_id,
                        platform_version,
                    ),
                    version => Err(ProtocolError::UnknownVersionMismatch {
                        method: "Document::try_from_owned_replace_transition_action".to_string(),
                        known_versions: vec![0, 1, 2],
                        received: version,
                    }),
                }
            }
        }
    }
}
