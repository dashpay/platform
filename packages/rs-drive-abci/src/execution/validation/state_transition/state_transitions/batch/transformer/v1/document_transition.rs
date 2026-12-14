use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use super::asset_actions::{carry_purchased_document, BatchTransitionJudgedAssetActionTransformerV1};
use crate::execution::validation::state_transition::state_transitions::batch::transformer::v0::moderator_fields::judge_moderator_field_write;
use crate::execution::validation::state_transition::state_transitions::batch::transformer::v0::property_constraint_aggregates::attach_property_constraint_reads;
use crate::execution::validation::state_transition::state_transitions::batch::transformer::v0::retraction::judge_barred_replace;
use crate::execution::validation::state_transition::state_transitions::batch::transformer::v0::BatchTransitionInternalTransformerV0;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::validation::state_transition::batch::action_validation::document::document_permissions::{
    not_permitted, refusal_before_reads,
};
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContextMethodsV0;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::ConsensusError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::{DocumentTypeV0Getters, DocumentTypeV2Getters};
use dpp::data_contract::document_type::permissions::{
    ChangeSet, DocumentAction, DocumentPermissions, DocumentTypePermissionsGetters,
};
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::data_contract::DataContract;
use dpp::document::{Document, DocumentV0Getters};
use dpp::platform_value::Value;
use dpp::prelude::{Identifier, UserFeeIncrease};
use dpp::state_transition::batch_transition::batched_transition::document_replace_transition::v0::v0_methods::DocumentReplaceTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::document_transition::{
    DocumentTransition, DocumentTransitionV0Methods,
};
use dpp::state_transition::batch_transition::batched_transition::document_create_transition::v0::v0_methods::DocumentCreateTransitionV0Methods;
use dpp::state_transition::batch_transition::document_base_transition::document_base_transition_trait::DocumentBaseTransitionAccessors;
use dpp::state_transition::batch_transition::document_base_transition::v0::v0_methods::DocumentBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::validation::ConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::drive::contract::DataContractFetchInfo;
use drive::drive::Drive;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::batch::batched_transition::document_transition::document_create_transition_action::DocumentCreateTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_delete_transition_action::v0::DocumentDeleteTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_replace_transition_action::{
    DocumentReplaceTransitionAction, DocumentReplaceTransitionActionAccessorsV0, JudgedReplace,
};
use drive::state_transition_action::batch::batched_transition::document_transition::DocumentTransitionAction;
use drive::state_transition_action::batch::batched_transition::BatchedTransitionAction;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// The batch transformer's per-document generation 1 (protocol version 16).
pub(in crate::execution::validation::state_transition::state_transitions::batch::transformer) trait BatchTransitionDocumentTransformerV1
{
    /// Transforms one document transition of `owner_id`, the signer. On a document type with
    /// `permissions`:
    ///
    /// - a replace is not held to the stored owner: it is written in the stored owner's name,
    ///   its storage with whoever `storage_holders` says holds it, and carries what the
    ///   permission decision reads (the change set and the stored document). A barred signer's
    ///   replace passes only for its own document. The read-free part of the decision refuses a
    ///   replace no rule could permit.
    /// - a create carries its change set, which create advanced structure judges read-free and
    ///   create state validation decides on.
    /// - a delete no rule could permit, whoever the owner is, is refused read-free; a delete
    ///   carries the bar contract moderation let it through under, judged by state validation;
    ///   without state validation a barred signer's delete is refused read-free as any other's
    ///   is. An erase is never refused here: only state validation tells a first erase from an
    ///   erasure's continuation, which any identity may send. The gate refuses a barred
    ///   signer's erase, as on every type.
    ///
    /// - a transfer or a price update is not held to the stored owner, and a purchase is judged
    ///   by the type's purchase rules: each is refused before any read when no rule could
    ///   permit it, and carries the stored document; a price update keeps the document's
    ///   storage with whoever holds it.
    ///
    /// Every other type is transformed by generation 0, its replace naming the signer, its
    /// owner, as the stored owner.
    #[allow(clippy::too_many_arguments)]
    fn transform_document_transition_v1(
        drive: &Drive,
        transaction: TransactionArg,
        validate_against_state: bool,
        block_info: &BlockInfo,
        data_contract_fetch_info: Arc<DataContractFetchInfo>,
        transition: &DocumentTransition,
        replaced_documents: &[Document],
        storage_holders: &BTreeMap<Identifier, Option<Identifier>>,
        user_fee_increase: UserFeeIncrease,
        owner_id: Identifier,
        bar: Option<&ConsensusError>,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<BatchedTransitionAction>, Error>;
}

impl BatchTransitionDocumentTransformerV1 for BatchTransition {
    fn transform_document_transition_v1(
        drive: &Drive,
        transaction: TransactionArg,
        validate_against_state: bool,
        block_info: &BlockInfo,
        data_contract_fetch_info: Arc<DataContractFetchInfo>,
        transition: &DocumentTransition,
        replaced_documents: &[Document],
        storage_holders: &BTreeMap<Identifier, Option<Identifier>>,
        user_fee_increase: UserFeeIncrease,
        owner_id: Identifier,
        bar: Option<&ConsensusError>,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<BatchedTransitionAction>, Error> {
        let fetch_info = data_contract_fetch_info.clone();
        let contract = &fetch_info.contract;
        let permissions = contract
            .document_types()
            .get(transition.base().document_type_name())
            .and_then(|document_type| document_type.permissions());
        let as_generation_0 = |execution_context: &mut StateTransitionExecutionContext| {
            Self::transform_document_transition_v0(
                drive,
                transaction,
                validate_against_state,
                block_info,
                data_contract_fetch_info.clone(),
                transition,
                replaced_documents,
                user_fee_increase,
                owner_id,
                bar,
                execution_context,
                platform_version,
            )
        };
        let Some(permissions) = permissions else {
            let mut result = as_generation_0(execution_context)?;
            // The owner signs every replace on such a type, the transformer having checked it,
            // and the replace is written in its name
            if let Some(replace) = replace_action_mut(&mut result) {
                replace.set_written_in_the_name_of(owner_id, None);
            }
            return Ok(result);
        };
        match transition {
            DocumentTransition::Replace(_) => Self::transform_judged_replace_v1(
                drive,
                transaction,
                validate_against_state,
                block_info,
                data_contract_fetch_info.clone(),
                permissions,
                transition,
                replaced_documents,
                storage_holders,
                user_fee_increase,
                owner_id,
                bar,
                execution_context,
                platform_version,
            ),
            DocumentTransition::Create(create_transition) => {
                let mut result = as_generation_0(execution_context)?;
                if let Some(BatchedTransitionAction::DocumentAction(
                    DocumentTransitionAction::CreateAction(create_action),
                )) = result.data.as_mut().filter(|_| result.errors.is_empty())
                {
                    let written = create_action.data();
                    let document_type = contract
                        .document_type_for_name(create_transition.base().document_type_name())?;
                    let filled =
                        filled_properties(document_type, written, create_transition.data());
                    let admitted = admitted_moderator_fields(contract, transition, written.keys());
                    let change_set = ChangeSet::of_create(written, &filled, &admitted);
                    create_action.set_change_set(change_set);
                }
                Ok(result)
            }
            DocumentTransition::Delete(delete_transition) => {
                // The stored document is not fetched for a delete: refused here only when no
                // rule could permit it whoever owns the document. A barred signer's delete is
                // left to state validation, when it runs, which refuses it with the bar unless
                // the document is its own, whatever the rules could name; without it (check tx
                // of a batch it does not validate against the state) the read-free refusal
                // stands, as for a signer without a bar
                let refusal = match bar {
                    Some(_) if validate_against_state => None,
                    _ => refusal_before_reads(
                        permissions,
                        contract,
                        delete_transition.base().document_type_name(),
                        DocumentAction::Delete,
                        owner_id,
                        owner_id,
                        None,
                        None,
                        false,
                        platform_version,
                    )?,
                };
                if let Some(error) = refusal.map(|reason| {
                    not_permitted(
                        delete_transition.base(),
                        owner_id,
                        DocumentAction::Delete,
                        reason,
                    )
                }) {
                    // Refused before generation 0 runs: what every document transition pays
                    // and is refused for is charged here, once, as on every other refusal
                    if let Some(refusal) = Self::document_transition_preamble_v0(
                        transition,
                        owner_id,
                        execution_context,
                        platform_version,
                    )? {
                        return Ok(refusal);
                    }
                    return Self::failed_per_transition_action(
                        delete_transition.base(),
                        owner_id,
                        vec![error],
                        platform_version,
                    );
                }
                let mut result = as_generation_0(execution_context)?;
                if let (
                    Some(bar),
                    Some(BatchedTransitionAction::DocumentAction(
                        DocumentTransitionAction::DeleteAction(delete_action),
                    )),
                ) = (bar, result.data.as_mut())
                {
                    delete_action.set_bar(bar.clone());
                }
                Ok(result)
            }
            DocumentTransition::Transfer(_) | DocumentTransition::UpdatePrice(_) => {
                Self::transform_judged_asset_action_v1(
                    drive,
                    transaction,
                    validate_against_state,
                    block_info,
                    data_contract_fetch_info.clone(),
                    permissions,
                    transition,
                    replaced_documents,
                    storage_holders,
                    user_fee_increase,
                    owner_id,
                    execution_context,
                    platform_version,
                )
            }
            DocumentTransition::Purchase(purchase_transition) => {
                // The buyer is judged by the type's purchase rules, read-free first, on the
                // stored document generation 0 then checks the listing of
                let base = purchase_transition.base();
                if let Some(stored) = replaced_documents
                    .iter()
                    .find(|document| document.id() == base.id())
                {
                    if let Some(reason) = refusal_before_reads(
                        permissions,
                        contract,
                        base.document_type_name(),
                        DocumentAction::Purchase,
                        owner_id,
                        stored.owner_id(),
                        stored.creator_id(),
                        None,
                        true,
                        platform_version,
                    )? {
                        // Refused before generation 0 runs: what every document transition
                        // pays and is refused for is charged here, once
                        if let Some(refusal) = Self::document_transition_preamble_v0(
                            transition,
                            owner_id,
                            execution_context,
                            platform_version,
                        )? {
                            return Ok(refusal);
                        }
                        return Self::failed_per_transition_action(
                            base,
                            owner_id,
                            vec![not_permitted(
                                base,
                                owner_id,
                                DocumentAction::Purchase,
                                reason,
                            )],
                            platform_version,
                        );
                    }
                }
                let mut result = as_generation_0(execution_context)?;
                carry_purchased_document(&mut result, replaced_documents, base.id());
                Ok(result)
            }
            _ => as_generation_0(execution_context),
        }
    }
}

/// The replace arm of generation 1 on a document type with `permissions`.
trait BatchTransitionJudgedReplaceTransformerV1 {
    #[allow(clippy::too_many_arguments)]
    fn transform_judged_replace_v1(
        drive: &Drive,
        transaction: TransactionArg,
        validate_against_state: bool,
        block_info: &BlockInfo,
        data_contract_fetch_info: Arc<DataContractFetchInfo>,
        permissions: &DocumentPermissions,
        transition: &DocumentTransition,
        replaced_documents: &[Document],
        storage_holders: &BTreeMap<Identifier, Option<Identifier>>,
        user_fee_increase: UserFeeIncrease,
        owner_id: Identifier,
        bar: Option<&ConsensusError>,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<BatchedTransitionAction>, Error>;
}

impl BatchTransitionJudgedReplaceTransformerV1 for BatchTransition {
    /// Generation 0's replace arm without its owner check: the replace is built for the signer,
    /// `owner_id`, and written in the name of the stored document's owner.
    fn transform_judged_replace_v1(
        drive: &Drive,
        transaction: TransactionArg,
        validate_against_state: bool,
        block_info: &BlockInfo,
        data_contract_fetch_info: Arc<DataContractFetchInfo>,
        permissions: &DocumentPermissions,
        transition: &DocumentTransition,
        replaced_documents: &[Document],
        storage_holders: &BTreeMap<Identifier, Option<Identifier>>,
        user_fee_increase: UserFeeIncrease,
        owner_id: Identifier,
        bar: Option<&ConsensusError>,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<BatchedTransitionAction>, Error> {
        let DocumentTransition::Replace(document_replace_transition) = transition else {
            return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                "the judged replace arm transforms a replace",
            )));
        };
        // What every document transition pays and is refused for, as generation 0 charges it
        if let Some(refusal) = Self::document_transition_preamble_v0(
            transition,
            owner_id,
            execution_context,
            platform_version,
        )? {
            return Ok(refusal);
        }
        let contract = &data_contract_fetch_info.contract;
        let validation_result = Self::find_replaced_document_v0(transition, replaced_documents);
        if !validation_result.is_valid_with_data() {
            return Self::failed_per_transition_action(
                document_replace_transition.base(),
                owner_id,
                validation_result.errors,
                platform_version,
            );
        }
        let original_document = validation_result.into_data()?;
        let stored_owner_id = original_document.owner_id();

        if validate_against_state {
            let validation_result = Self::check_revision_is_bumped_by_one_during_replace_v0(
                document_replace_transition.revision(),
                document_replace_transition.base().id(),
                original_document,
            );
            if !validation_result.is_valid() {
                return Self::failed_per_transition_action(
                    document_replace_transition.base(),
                    owner_id,
                    validation_result.errors,
                    platform_version,
                );
            }
        }

        // A barred signer's replace goes on only for its own document, and only as a
        // retraction
        if bar.is_some() && owner_id != stored_owner_id {
            if let Some(bar) = bar {
                return Self::failed_per_transition_action(
                    document_replace_transition.base(),
                    owner_id,
                    vec![bar.clone()],
                    platform_version,
                );
            }
        }

        let (mut document_replace_action, fee_result) =
            DocumentReplaceTransitionAction::try_from_borrowed_document_replace_transition(
                drive,
                transaction,
                document_replace_transition,
                owner_id,
                original_document,
                block_info,
                user_fee_increase,
                |_identifier| Ok(data_contract_fetch_info.clone()),
                platform_version,
            )?;
        execution_context.add_operation(ValidationOperation::PrecalculatedOperation(fee_result));

        if let Some(bar) = bar {
            if let Some(error) = judge_barred_replace(
                contract,
                &document_replace_action,
                original_document,
                owner_id,
                bar,
            ) {
                return Self::failed_per_transition_action(
                    document_replace_transition.base(),
                    owner_id,
                    vec![error],
                    platform_version,
                );
            }
        }

        // The fields the replace changes as the document stores them, compared once for the
        // moderation judgement and the permission decision, which both read them: a value that
        // compares equal but is stored apart, such as a negative zero, is a change to each. The
        // moderation judgement stamps the action and leaves its properties as they are
        let document_type = contract
            .document_type_for_name(document_replace_transition.base().document_type_name())?;
        let changed_fields = replace_action_mut(&mut document_replace_action).map(|replace| {
            ChangeSet::stored_changes(
                original_document.properties(),
                replace.data(),
                document_type.properties(),
            )
        });

        // A field only the contract's moderators write, changed by a writer who does not
        // moderate it, refused; by one who does, stamped
        if let Some(error) = judge_moderator_field_write(
            drive,
            contract,
            &mut document_replace_action,
            owner_id,
            changed_fields.as_ref(),
            block_info,
            execution_context,
            transaction,
            platform_version,
        )? {
            return Self::failed_per_transition_action(
                document_replace_transition.base(),
                owner_id,
                vec![error],
                platform_version,
            );
        }

        // What the replace changes, as the decision judges it, and the read-free part of the
        // decision on it
        let change_set = match (
            replace_action_mut(&mut document_replace_action),
            changed_fields.as_ref(),
        ) {
            (Some(replace), Some(changed_fields)) => {
                let written = replace.data();
                let filled =
                    filled_properties(document_type, written, document_replace_transition.data());
                let admitted =
                    admitted_moderator_fields(contract, transition, changed_fields.iter());
                Some(ChangeSet::of_stored_changes(
                    changed_fields,
                    &filled,
                    &admitted,
                    owner_id == stored_owner_id,
                ))
            }
            _ => None,
        };
        let Some(change_set) = change_set else {
            // Refused already
            return Ok(document_replace_action);
        };
        let refusal = refusal_before_reads(
            permissions,
            contract,
            document_replace_transition.base().document_type_name(),
            DocumentAction::Replace,
            owner_id,
            stored_owner_id,
            original_document.creator_id(),
            Some(&change_set),
            true,
            platform_version,
        )?;
        if let Some(reason) = refusal {
            return Self::failed_per_transition_action(
                document_replace_transition.base(),
                owner_id,
                vec![not_permitted(
                    document_replace_transition.base(),
                    owner_id,
                    DocumentAction::Replace,
                    reason,
                )],
                platform_version,
            );
        }

        // The `countOf` and `sumOf` totals the rules judging the write read, and the stored
        // version they read through `$old.`, the stored owner the document's
        attach_property_constraint_reads(
            drive,
            contract,
            &mut document_replace_action,
            Some(original_document),
            stored_owner_id,
            block_info,
            execution_context,
            transaction,
            platform_version,
        )?;

        if let Some(replace) = replace_action_mut(&mut document_replace_action) {
            replace.set_written_in_the_name_of(
                stored_owner_id,
                storage_holders
                    .get(&original_document.id())
                    .copied()
                    .flatten(),
            );
            if let Some(bar) = bar {
                replace.set_bar(bar.clone());
            }
            // The revision records who wrote it when that is not the owner
            replace.set_editor_id((owner_id != stored_owner_id).then_some(owner_id));
            replace.set_judged(JudgedReplace {
                change_set,
                stored: original_document.clone(),
            });
        }
        Ok(document_replace_action)
    }
}

/// The replace action of a transformed transition that was not refused.
fn replace_action_mut(
    result: &mut ConsensusValidationResult<BatchedTransitionAction>,
) -> Option<&mut DocumentReplaceTransitionAction> {
    if !result.errors.is_empty() {
        return None;
    }
    match result.data.as_mut() {
        Some(BatchedTransitionAction::DocumentAction(DocumentTransitionAction::ReplaceAction(
            replace,
        ))) => Some(replace),
        _ => None,
    }
}

/// The properties whose value the writer does not choose, which no grant needs to cover: those
/// `document_type` declares so ([`ChangeSet::generated_exclusions`]), and those of `written` the
/// platform filled in, which the transition, whose data is `supplied`, did not carry.
fn filled_properties(
    document_type: DocumentTypeRef<'_>,
    written: &BTreeMap<String, Value>,
    supplied: &BTreeMap<String, Value>,
) -> BTreeSet<String> {
    let mut filled = ChangeSet::generated_exclusions(document_type);
    filled.extend(
        written
            .keys()
            .filter(|property| !supplied.contains_key(*property))
            .cloned(),
    );
    filled
}

/// The fields of `written` the type keeps for the contract's moderators that the moderation
/// judgement admitted: every such field a write that passed `judge_moderator_field_write` sets
/// or changes, whose writer moderates the contract. Kept apart from the decision so that how a
/// moderator's write is judged by a type's permissions is decided in one place.
fn admitted_moderator_fields<'a>(
    contract: &DataContract,
    transition: &DocumentTransition,
    written: impl Iterator<Item = &'a String>,
) -> BTreeSet<String> {
    let Some(document_type) =
        contract.document_type_optional_for_name(transition.base().document_type_name())
    else {
        return BTreeSet::new();
    };
    let moderator_fields = document_type.moderator_changeable_fields();
    written
        .filter(|field| moderator_fields.contains(*field))
        .cloned()
        .collect()
}
