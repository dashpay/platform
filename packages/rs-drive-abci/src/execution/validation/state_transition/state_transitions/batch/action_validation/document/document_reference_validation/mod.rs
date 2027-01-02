pub(crate) mod choose_first_reservation;
pub(crate) mod reference_lookup_reservation;
pub mod v0;
pub mod v1;
pub mod v2;

pub(crate) use v2::{ReferencedContracts, RoleLeafReads};

use std::collections::{BTreeMap, BTreeSet};

use dpp::block::block_info::BlockInfo;
use dpp::data_contract::document_type::property_constraints::DocumentSystemValues;
use dpp::data_contract::document_type::{DocumentPropertyReferenceTarget, DocumentTypeRef};
use dpp::data_contract::DataContract;
use dpp::identifier::Identifier;
use dpp::platform_value::Value;
use dpp::validation::{ConsensusValidationResult, SimpleConsensusValidationResult};
use dpp::version::PlatformVersion;
use drive::query::TransactionArg;
use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionAction;
use drive::state_transition_action::batch::batched_transition::document_transition::document_create_transition_action::ConsumedDocument;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::batch::action_validation::document::document_reference_validation::v0::DocumentReferenceValidationV0;
use crate::execution::validation::state_transition::batch::action_validation::document::document_reference_validation::v1::DocumentReferenceValidationV1;
use crate::execution::validation::state_transition::batch::action_validation::document::document_reference_validation::v2::DocumentReferenceValidationV2;
use crate::platform_types::platform::PlatformStateRef;

/// A document a create consumes: the commitment a `refersTo` lookup with a computed key
/// declaring `consume` found, with what a refusal naming the reference needs should the
/// batch touch the same document elsewhere.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ConsumedLookupDocument {
    /// The document the create deletes.
    pub(crate) document: ConsumedDocument,
    /// The value the reference was checked for: the writer, the creator, or the property's
    /// value (one element's for a typed array).
    pub(crate) referenced_id: Identifier,
    /// The leaf declaring the lookup.
    pub(crate) reference_target: DocumentPropertyReferenceTarget,
    /// How the reference errors name the reference.
    pub(crate) path: String,
}

pub(crate) trait DocumentReferenceValidation {
    /// Whether the top-level `property` of this document's type is a
    /// `refersTo: deletableDocument` reference whose target `referenced_id`
    /// is no longer in state. `false` for any other property.
    ///
    /// Read by the immutable-property check on replaces: clearing an
    /// `immutable` deletableDocument reference is the one way left to
    /// rewrite a document whose target was deleted, and it is only allowed
    /// once the target really is gone.
    #[allow(clippy::too_many_arguments)]
    ///
    /// A foreign contract it reads is one of the write's `referenced_contracts` (see
    /// [`Self::validate_document_references`]): from protocol version 16 a write is refused
    /// when it would be one contract too many.
    #[allow(clippy::too_many_arguments)]
    fn deletable_document_reference_target_is_gone(
        &self,
        property: &str,
        referenced_id: Identifier,
        referenced_contracts: &mut ReferencedContracts,
        platform: &PlatformStateRef,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<bool>, Error>;

    /// Validates the document's `refersTo` references against platform state:
    /// an identifier property's value, and each element of a typed array whose
    /// `items` declare one, which is refused with the error a single reference
    /// would give and named by its list path (`reasons[2]`). A value declared
    /// by a reference expression is checked operand by operand in declared
    /// order: an `anyOf` holds when one operand does and is otherwise refused
    /// with the last operand's error, an `allOf` holds when every operand does
    /// and is otherwise refused with the first failing operand's error.
    ///
    /// When `changed_fields` is provided (replace transitions), only references on
    /// those fields are validated. A reference also counts as changed when a
    /// property bound to it changed: a `where` referring value
    /// or an `identityPublicKey` key id property. A writer gate, an agreement
    /// keyed by `$ownerId`, is validated on every replace regardless, and so
    /// is a `contract` reference whose `contractRequirements` carry an
    /// `owner` requirement on a document type whose documents can be
    /// transferred or traded, since the requirement is judged against the
    /// writer.
    /// `stored_values` (replace transitions) holds the stored value of each
    /// changed property: a changed typed array of references re-validates
    /// only the elements the stored list did not hold, unless a bound
    /// property changed, a writer gate or such an owner requirement applies
    /// or its target is deletable.
    ///
    /// `owner_id` is the writer, the transition's owner: a `where` entry whose
    /// referring value is `$ownerId` compares it, an `identityPublicKey`
    /// reference on a key id property with `identityProperty: $ownerId` names
    /// its key, and the document type's `ownerRefersTo` declaration is checked
    /// with it as the value (under the replace rules of its target), since it
    /// lives on the transition rather than in `document_data`. `actor_id` is the
    /// identity signing the transition, which a reference naming `$actorId`
    /// reads (`apply_property_reference` 2): generation 2 reads it, generations
    /// 0 and 1, which no such reference reaches, are not handed it.
    /// `creator_id` is the document's creator for the `$creatorId` form and
    /// the value of the document type's `creatorRefersTo`: the writer on a
    /// create, the stored creator on a replace. It is `None` on a replace of a
    /// document that records none: its type records no creator ids
    /// (registration then admits neither), or it was written before its type
    /// did: a `$creatorId` key id property a contract update added may then
    /// not be set, and an update cannot add a `creatorRefersTo`.
    ///
    /// A lookup with a computed key reveals a commitment and is judged on a create only
    /// (`changed_fields` is `None`): the document it finds must meet the reference's
    /// `minimumAgeBlocks`, and when the reference declares `consume` the document is pushed onto
    /// `consumed_documents` for the caller to delete with the create once it accepts it. A
    /// replace leaves it alone, since nothing it reads can have changed.
    /// `opens_or_joins_contest` is whether the write is a create that opens or joins a contest
    /// (it states the contest's fund): from protocol version 15 such a create reads no
    /// `chooseFirst` competitors when its contest decides the `chooseFirst` (commitments to the
    /// contest's values alone, ranked by creation height alone, at least a block old), the
    /// contest deciding between its contenders.
    /// Generation 0 does not take it, and holds every create to `chooseFirst`.
    ///
    /// When `derived_index_values` is given (a create, protocol version 14), an accepted write
    /// records there the value of each derived index property of the document type, read from
    /// the document its reference points at, which this validation fetched: Drive keys the
    /// new document by them without reading those documents again. A value whose document it
    /// did not fetch is left out, for Drive to read.
    ///
    /// `referring_system` holds the system values of the document being written (its owner,
    /// times and heights, as a `propertyConstraints` rule judges it), which a `where` entry
    /// bounded by a time or height reads. A reference the type's `propertyConstraints` rules
    /// read through (`{ "referenced": [reference, field] }`) is checked on every replace, and
    /// an accepted write records in `referenced_documents`, under the reference property, the
    /// values those rules read of the document its check found (or of its removal record),
    /// for the caller to judge the rules on without another read. A reference left out
    /// records nothing.
    ///
    /// `referenced_contracts` holds the foreign contracts the write has read so far, for this
    /// validation and [`Self::deletable_document_reference_target_is_gone`] to share: each is
    /// built once, and together they are at most `max_referenced_contracts_per_document`.
    /// Generation 2 (protocol version 16) alone is handed it.
    #[allow(clippy::too_many_arguments)]
    fn validate_document_references(
        &self,
        document_data: &BTreeMap<String, Value>,
        owner_id: Identifier,
        actor_id: Identifier,
        creator_id: Option<Identifier>,
        referring_system: &DocumentSystemValues,
        changed_fields: Option<&BTreeSet<String>>,
        stored_values: Option<&BTreeMap<String, Value>>,
        opens_or_joins_contest: bool,
        platform: &PlatformStateRef,
        block_info: &BlockInfo,
        consumed_documents: &mut Vec<ConsumedLookupDocument>,
        derived_index_values: Option<&mut BTreeMap<String, Value>>,
        referenced_documents: &mut BTreeMap<String, Value>,
        referenced_contracts: &mut ReferencedContracts,
        transaction: TransactionArg,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

impl DocumentReferenceValidation for DocumentBaseTransitionAction {
    fn deletable_document_reference_target_is_gone(
        &self,
        property: &str,
        referenced_id: Identifier,
        referenced_contracts: &mut ReferencedContracts,
        platform: &PlatformStateRef,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<bool>, Error> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .batch_state_transition
            .document_reference_validation
        {
            // Generation 1 changes nothing this check reads: what a consume keeps and a
            // contested create's `chooseFirst` belong to a create's lookup, and a dynamic
            // reference, which it resolves, is never deletable. Neither shares contracts
            0 | 1 => self
                .deletable_document_reference_target_is_gone_v0(
                    property,
                    referenced_id,
                    platform,
                    block_info,
                    transaction,
                    execution_context,
                    platform_version,
                )
                .map(ConsensusValidationResult::new_with_data),
            2 => {
                let is_gone = self.deletable_document_reference_target_is_gone_v2(
                    property,
                    referenced_id,
                    referenced_contracts,
                    platform,
                    block_info,
                    transaction,
                    execution_context,
                    platform_version,
                )?;
                execution_context.check_fee_limit(platform_version)?;
                Ok(is_gone)
            }
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "DocumentBaseTransitionAction::deletable_document_reference_target_is_gone"
                    .to_string(),
                known_versions: vec![0, 1, 2],
                received: version,
            })),
        }
    }

    fn validate_document_references(
        &self,
        document_data: &BTreeMap<String, Value>,
        owner_id: Identifier,
        actor_id: Identifier,
        creator_id: Option<Identifier>,
        referring_system: &DocumentSystemValues,
        changed_fields: Option<&BTreeSet<String>>,
        stored_values: Option<&BTreeMap<String, Value>>,
        opens_or_joins_contest: bool,
        platform: &PlatformStateRef,
        block_info: &BlockInfo,
        consumed_documents: &mut Vec<ConsumedLookupDocument>,
        derived_index_values: Option<&mut BTreeMap<String, Value>>,
        referenced_documents: &mut BTreeMap<String, Value>,
        referenced_contracts: &mut ReferencedContracts,
        transaction: TransactionArg,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        match platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .batch_state_transition
            .document_reference_validation
        {
            0 => self.validate_document_references_v0(
                document_data,
                owner_id,
                creator_id,
                referring_system,
                changed_fields,
                stored_values,
                platform,
                block_info,
                consumed_documents,
                derived_index_values,
                referenced_documents,
                transaction,
                execution_context,
                platform_version,
            ),
            1 => self.validate_document_references_v1(
                document_data,
                owner_id,
                creator_id,
                referring_system,
                changed_fields,
                stored_values,
                opens_or_joins_contest,
                platform,
                block_info,
                consumed_documents,
                derived_index_values,
                referenced_documents,
                transaction,
                execution_context,
                platform_version,
            ),
            2 => self.validate_document_references_v2(
                document_data,
                owner_id,
                actor_id,
                creator_id,
                referring_system,
                changed_fields,
                stored_values,
                opens_or_joins_contest,
                platform,
                block_info,
                consumed_documents,
                derived_index_values,
                referenced_documents,
                referenced_contracts,
                transaction,
                execution_context,
                platform_version,
            ),
            version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "DocumentBaseTransitionAction::validate_document_references".to_string(),
                known_versions: vec![0, 1, 2],
                received: version,
            })),
        }
    }
}

/// Whether `actor_id` holds the role leaf `reference_target`, resolved by the document reference
/// validation generation `platform_version` selects (`document_reference_validation`): only
/// generation 2, which reads the actor, resolves a role.
#[allow(clippy::too_many_arguments)]
pub(crate) fn role_leaf_holds(
    contract: &DataContract,
    document_type: DocumentTypeRef<'_>,
    acted_on: &BTreeMap<String, Value>,
    owner_id: Identifier,
    actor_id: Identifier,
    acted_on_system: &DocumentSystemValues,
    reference_target: &DocumentPropertyReferenceTarget,
    referenced_id: [u8; 32],
    role_name: &str,
    reads: &mut RoleLeafReads,
    platform: &PlatformStateRef,
    block_info: &BlockInfo,
    transaction: TransactionArg,
    execution_context: &mut StateTransitionExecutionContext,
    platform_version: &PlatformVersion,
) -> Result<bool, Error> {
    match platform_version
        .drive_abci
        .validation_and_processing
        .state_transitions
        .batch_state_transition
        .document_reference_validation
    {
        2 => v2::role_leaf_holds(
            contract,
            document_type,
            acted_on,
            owner_id,
            actor_id,
            acted_on_system,
            reference_target,
            referenced_id,
            role_name,
            reads,
            platform,
            block_info,
            transaction,
            execution_context,
            platform_version,
        ),
        version => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
            method: "role_leaf_holds".to_string(),
            known_versions: vec![2],
            received: version,
        })),
    }
}
