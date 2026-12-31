use dpp::consensus::ConsensusError;
use dpp::data_contract::document_type::permissions::ChangeSet;
use dpp::fee::Credits;
pub mod transformer;

use dpp::data_contract::document_type::property_constraints::{
    AggregateRead, StoredSystemValues,
};
use crate::state_transition_action::batch::batched_transition::document_transition::property_constraint_reads::PropertyConstraintReads;
use dpp::document::{Document, DocumentV0};
use dpp::identity::TimestampMillis;
use dpp::platform_value::{Identifier, Value};
use dpp::prelude::{BlockHeight, CoreBlockHeight, Revision};
use dpp::ProtocolError;

use std::collections::{BTreeMap, BTreeSet};

use crate::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::{DocumentBaseTransitionAction, DocumentBaseTransitionActionAccessorsV0};
use dpp::version::PlatformVersion;

/// document replace transition action v0
#[derive(Debug, Clone)]
pub struct DocumentReplaceTransitionActionV0 {
    /// Document Base Transition
    pub base: DocumentBaseTransitionAction,
    /// The current revision we are setting
    pub revision: Revision,
    /// The time the document was last updated
    pub created_at: Option<TimestampMillis>,
    /// The time the document was last updated
    pub updated_at: Option<TimestampMillis>,
    /// The time the document was last transferred
    pub transferred_at: Option<TimestampMillis>,
    /// The block height at which the document was created
    pub created_at_block_height: Option<BlockHeight>,
    /// The block height at which the document was last updated
    pub updated_at_block_height: Option<BlockHeight>,
    /// The block height at which the document was last transferred
    pub transferred_at_block_height: Option<BlockHeight>,
    /// The core block height at which the document was created
    pub created_at_core_block_height: Option<CoreBlockHeight>,
    /// The core block height at which the document was last updated
    pub updated_at_core_block_height: Option<CoreBlockHeight>,
    /// The core block height at which the document was last transferred
    pub transferred_at_core_block_height: Option<CoreBlockHeight>,
    /// Document properties
    pub data: BTreeMap<String, Value>,
    /// Updated fields
    pub changed_data_fields: BTreeSet<String>,
    /// The identifier each REMOVED top-level property held in the stored
    /// document (removed properties that held anything else are absent).
    /// Read by the immutable-property check, which lets an `immutable`
    /// `deletableDocument` reference be cleared once the document it
    /// pointed at is gone: the stored value is the only record of what
    /// that was.
    pub removed_identifier_fields: BTreeMap<String, Identifier>,
    /// The stored value of each `changed_data_fields` property the stored
    /// document held (the changed and the removed ones, not the added ones).
    /// Read by the reference validation, which re-validates only the
    /// elements of a changed typed array of references that the stored list
    /// did not already hold, as an unchanged single reference is not
    /// re-validated either; and by the immutable-property check, which
    /// rebuilds the stored document's properties from `data` and these for a
    /// condition reading them through `$old.`.
    pub stored_changed_values: BTreeMap<String, Value>,
    /// Creator id
    pub creator_id: Option<Identifier>,
    /// When a moderator of the contract last wrote the fields the document type keeps for
    /// its moderators: the stored document's, carried over, or the replace's block time when
    /// its owner moderates the contract and changes one of them
    pub moderated_at: Option<TimestampMillis>,
    /// The moderator who last wrote those fields: the stored document's, or the owner's, as
    /// `moderated_at`
    pub moderated_by: Option<Identifier>,
    /// The identity writing this revision when it is not the document's owner, which the
    /// written document records as `$editorId`: set on a document type with permissions
    /// (protocol version 16) when the signer is not the stored owner, never carried over from
    /// the stored document. `None` when the owner writes it.
    pub editor_id: Option<Identifier>,
    /// What the document type's `propertyConstraints` rules read beyond the document,
    /// attached once the action is built ([`PropertyConstraintReads`]): the `countOf` and
    /// `sumOf` totals, each as it will be once this write is done, and the system values of
    /// the stored version it replaces, which a rule reads through `$old.`.
    pub property_constraint_reads: Option<Box<PropertyConstraintReads>>,
    /// The owner of the stored document, when the replace is written in its name by another
    /// identity, which document permissions grant from protocol version 16; `None` when the
    /// signer owns it.
    pub stored_owner_id: Option<Identifier>,
    /// Whoever holds the stored document's storage, as its storage flags name, when read;
    /// `None` for the owner.
    pub storage_holder_id: Option<Identifier>,
    /// The bar (a ban or a live suspension) contract moderation let this action through
    /// under, on a document type with permissions: the action then goes on only for the
    /// document's owner. `None` when no bar applies.
    pub bar: Option<ConsensusError>,
    /// What the replace changes, as a document type's permissions judge it, and the document
    /// it replaces, which the decision reads: computed where the action is built on a type
    /// with permissions; `None` on any other type. Boxed, since only such a replace holds them.
    pub judged: Option<Box<JudgedReplace>>,
}

/// What a permission decision on a replace reads that the replace does not carry otherwise.
#[derive(Debug, Clone)]
pub struct JudgedReplace {
    /// What the replace changes, as the decision judges it
    pub change_set: ChangeSet,
    /// The document the replace replaces, as stored
    pub stored: Document,
}

/// document replace transition action accessors v0
pub trait DocumentReplaceTransitionActionAccessorsV0 {
    /// base
    fn base(&self) -> &DocumentBaseTransitionAction;
    /// base owned
    fn base_owned(self) -> DocumentBaseTransitionAction;
    /// revision
    fn revision(&self) -> Revision;
    /// created at
    fn created_at(&self) -> Option<TimestampMillis>;
    /// updated at
    fn updated_at(&self) -> Option<TimestampMillis>;
    /// transferred at
    fn transferred_at(&self) -> Option<TimestampMillis>;
    /// Returns the block height at which the document was created.
    fn created_at_block_height(&self) -> Option<BlockHeight>;

    /// Returns the block height at which the document was last updated.
    fn updated_at_block_height(&self) -> Option<BlockHeight>;

    /// Returns the block height at which the document was last transferred.
    fn transferred_at_block_height(&self) -> Option<BlockHeight>;

    /// Returns the core block height at which the document was created.
    fn created_at_core_block_height(&self) -> Option<CoreBlockHeight>;

    /// Returns the core block height at which the document was last updated.
    fn updated_at_core_block_height(&self) -> Option<CoreBlockHeight>;

    /// Returns the core block height at which the document was last transferred.
    fn transferred_at_core_block_height(&self) -> Option<CoreBlockHeight>;

    /// data
    fn data(&self) -> &BTreeMap<String, Value>;

    /// The fields that have changed
    fn changed_data_fields(&self) -> &BTreeSet<String>;
    /// The identifier each removed top-level property held in the stored
    /// document
    fn removed_identifier_fields(&self) -> &BTreeMap<String, Identifier>;
    /// The stored value of each changed property the stored document held
    fn stored_changed_values(&self) -> &BTreeMap<String, Value>;
    /// data owned
    fn data_owned(self) -> BTreeMap<String, Value>;

    /// creator id
    fn creator_id(&self) -> Option<Identifier>;

    /// When a moderator last wrote the document's moderator fields
    fn moderated_at(&self) -> Option<TimestampMillis>;

    /// The moderator who last wrote the document's moderator fields
    fn moderated_by(&self) -> Option<Identifier>;

    /// The identity writing this revision when it is not the document's owner
    fn editor_id(&self) -> Option<Identifier>;

    /// Records the identity writing this revision when it is not the document's owner, `None`
    /// when the owner writes it
    fn set_editor_id(&mut self, editor_id: Option<Identifier>);

    /// Stamps the document as written at `moderated_at` by `moderator`, a moderator of the
    /// contract whose replace changes fields only moderators write
    fn set_moderated(&mut self, moderated_at: TimestampMillis, moderator: Identifier);

    /// The `countOf` and `sumOf` totals the rules judging this write read, each as it will
    /// be once the write is done
    fn property_constraint_aggregates(&self) -> &BTreeMap<AggregateRead, i128>;

    /// Sets the totals the rules judging this write read, once they are read from state
    fn set_property_constraint_aggregates(&mut self, aggregates: BTreeMap<AggregateRead, i128>);

    /// The owner, times, heights and revision of the stored version this write replaces,
    /// which a rule reads through `$old.`, when anything the document type declares reads them
    fn stored_system_values(&self) -> Option<&StoredSystemValues>;

    /// Sets the system values of the stored version this write replaces, once it is read
    fn set_stored_system_values(&mut self, values: StoredSystemValues);

    /// The owner of the stored document the replace is written in the name of, `None` when the
    /// signer owns it
    fn stored_owner_id(&self) -> Option<Identifier>;

    /// Whoever holds the stored document's storage, `None` for its owner
    fn storage_holder_id(&self) -> Option<Identifier>;

    /// The bar contract moderation let the replace through under, on a document type with
    /// permissions; `None` when no bar applies
    fn bar(&self) -> Option<&ConsensusError>;

    /// Records the bar contract moderation let the replace through under
    fn set_bar(&mut self, bar: ConsensusError);

    /// What a permission decision on the replace reads, on a type with permissions
    fn judged(&self) -> Option<&JudgedReplace>;

    /// Records what a permission decision on the replace reads
    fn set_judged(&mut self, judged: JudgedReplace);

    /// Keeps the stored document's listing at `price`: a replace carries only schema
    /// properties, so without this it writes the document without one
    fn keep_price(&mut self, price: Credits);

    /// Writes the replace in the name of `stored_owner_id`, the stored document's owner, its
    /// storage held by `storage_holder_id`
    fn set_written_in_the_name_of(
        &mut self,
        stored_owner_id: Identifier,
        storage_holder_id: Option<Identifier>,
    );
}

/// document from replace transition v0
pub trait DocumentFromReplaceTransitionActionV0 {
    /// Attempts to create a new `Document` from the given `DocumentReplaceTransitionAction` reference and `owner_id`.
    ///
    /// # Arguments
    ///
    /// * `value` - A reference to the `DocumentReplaceTransitionAction` containing information about the document being created.
    /// * `owner_id` - The `Identifier` of the document's owner.
    ///
    /// # Returns
    ///
    /// * `Result<Self, ProtocolError>` - A new `Document` object if successful, otherwise a `ProtocolError`.
    fn try_from_replace_transition_action_v0(
        value: &DocumentReplaceTransitionActionV0,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError>
    where
        Self: Sized;
    /// Attempts to create a new `Document` from the given `DocumentReplaceTransitionAction` instance and `owner_id`.
    ///
    /// # Arguments
    ///
    /// * `value` - A `DocumentReplaceTransitionAction` instance containing information about the document being created.
    /// * `owner_id` - The `Identifier` of the document's owner.
    ///
    /// # Returns
    ///
    /// * `Result<Self, ProtocolError>` - A new `Document` object if successful, otherwise a `ProtocolError`.
    fn try_from_owned_replace_transition_action_v0(
        value: DocumentReplaceTransitionActionV0,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError>
    where
        Self: Sized;
}

impl DocumentFromReplaceTransitionActionV0 for Document {
    fn try_from_replace_transition_action_v0(
        value: &DocumentReplaceTransitionActionV0,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let DocumentReplaceTransitionActionV0 {
            base,
            revision,
            created_at,
            updated_at,
            transferred_at,
            created_at_block_height,
            updated_at_block_height,
            transferred_at_block_height,
            created_at_core_block_height,
            updated_at_core_block_height,
            transferred_at_core_block_height,
            data,
            creator_id,
            moderated_at,
            moderated_by,
            ..
        } = value;

        let id = base.id();

        match platform_version
            .dpp
            .document_versions
            .document_structure_version
        {
            0 => Ok(DocumentV0 {
                contract_version: None,
                id,
                owner_id,
                properties: data.clone(),
                revision: Some(*revision),
                created_at: *created_at,
                updated_at: *updated_at,
                transferred_at: *transferred_at,
                created_at_block_height: *created_at_block_height,
                updated_at_block_height: *updated_at_block_height,
                transferred_at_block_height: *transferred_at_block_height,
                created_at_core_block_height: *created_at_core_block_height,
                updated_at_core_block_height: *updated_at_core_block_height,
                transferred_at_core_block_height: *transferred_at_core_block_height,
                creator_id: *creator_id,
                moderated_at: *moderated_at,
                moderated_by: *moderated_by,
                editor_id: None,
            }
            .into()),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "Document::try_from_replace_transition".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }

    fn try_from_owned_replace_transition_action_v0(
        value: DocumentReplaceTransitionActionV0,
        owner_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let DocumentReplaceTransitionActionV0 {
            base,
            revision,
            created_at,
            updated_at,
            transferred_at,
            created_at_block_height,
            updated_at_block_height,
            transferred_at_block_height,
            created_at_core_block_height,
            updated_at_core_block_height,
            transferred_at_core_block_height,
            data,
            creator_id,
            moderated_at,
            moderated_by,
            ..
        } = value;

        let id = base.id();

        match platform_version
            .dpp
            .document_versions
            .document_structure_version
        {
            0 => Ok(DocumentV0 {
                contract_version: None,
                id,
                owner_id,
                properties: data,
                revision: Some(revision),
                created_at,
                updated_at,
                transferred_at,
                created_at_block_height,
                updated_at_block_height,
                transferred_at_block_height,
                created_at_core_block_height,
                updated_at_core_block_height,
                transferred_at_core_block_height,
                creator_id,
                moderated_at,
                moderated_by,
                editor_id: None,
            }
            .into()),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "Document::try_from_replace_transition".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }
}
