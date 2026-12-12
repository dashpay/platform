use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::batch::action_validation::document::document_permissions::{
    not_permitted, refusal_before_reads,
};
use crate::execution::validation::state_transition::state_transitions::batch::transformer::v0::contract_moderation_gate::BatchTransitionContractModerationGate;
use crate::execution::validation::state_transition::state_transitions::batch::transformer::v0::property_constraint_aggregates::attach_property_constraint_reads;
use crate::execution::validation::state_transition::state_transitions::batch::transformer::v0::BatchTransitionInternalTransformerV0;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::state::contract_moderation::ContractModerationCounterpartyRole;
use dpp::data_contract::document_type::permissions::{DocumentAction, DocumentPermissions};
use dpp::document::{Document, DocumentV0Getters};
use dpp::prelude::{Identifier, UserFeeIncrease};
use dpp::state_transition::batch_transition::batched_transition::document_transfer_transition::v0::v0_methods::DocumentTransferTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::document_transition::{
    DocumentTransition, DocumentTransitionV0Methods,
};
use dpp::state_transition::batch_transition::batched_transition::document_update_price_transition::v0::v0_methods::DocumentUpdatePriceTransitionV0Methods;
use dpp::state_transition::batch_transition::document_base_transition::v0::v0_methods::DocumentBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::validation::ConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::drive::contract::DataContractFetchInfo;
use drive::drive::Drive;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::batch::batched_transition::document_transition::document_purchase_transition_action::DocumentPurchaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_transfer_transition_action::{
    DocumentTransferTransitionAction, DocumentTransferTransitionActionAccessorsV0,
};
use drive::state_transition_action::batch::batched_transition::document_transition::document_update_price_transition_action::{
    DocumentUpdatePriceTransitionAction, DocumentUpdatePriceTransitionActionAccessorsV0,
};
use drive::state_transition_action::batch::batched_transition::document_transition::DocumentTransitionAction;
use drive::state_transition_action::batch::batched_transition::BatchedTransitionAction;
use std::collections::BTreeMap;
use std::sync::Arc;

/// The transfer, price update and purchase arms of the per-document generation 1 on a document
/// type with `permissions`.
pub(super) trait BatchTransitionJudgedAssetActionTransformerV1 {
    /// A transfer or a price update of a document the signer, `owner_id`, need not own:
    /// generation 0's arm without its owner check. It is refused before the permission reads
    /// when no rule could permit it; a price update keeps the document's storage with whoever
    /// holds it; the action carries the stored document for the permission decision.
    #[allow(clippy::too_many_arguments)]
    fn transform_judged_asset_action_v1(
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
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<BatchedTransitionAction>, Error>;
}

impl BatchTransitionJudgedAssetActionTransformerV1 for BatchTransition {
    fn transform_judged_asset_action_v1(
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
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<BatchedTransitionAction>, Error> {
        let (action, revision) = match transition {
            DocumentTransition::Transfer(transfer) => {
                (DocumentAction::Transfer, transfer.revision())
            }
            DocumentTransition::UpdatePrice(update_price) => {
                (DocumentAction::UpdatePrice, update_price.revision())
            }
            _ => {
                return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                    "the judged asset action arm transforms a transfer or a price update",
                )))
            }
        };
        let base = transition.base();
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
                base,
                owner_id,
                validation_result.errors,
                platform_version,
            );
        }
        let original_document = validation_result.into_data()?;
        let stored_owner_id = original_document.owner_id();

        if let Some(reason) = refusal_before_reads(
            permissions,
            contract,
            base.document_type_name(),
            action,
            owner_id,
            stored_owner_id,
            original_document.creator_id(),
            None,
            true,
            platform_version,
        )? {
            return Self::failed_per_transition_action(
                base,
                owner_id,
                vec![not_permitted(base, owner_id, action, reason)],
                platform_version,
            );
        }

        if validate_against_state {
            let validation_result = Self::check_revision_is_bumped_by_one_during_replace_v0(
                revision,
                base.id(),
                original_document,
            );
            if !validation_result.is_valid() {
                return Self::failed_per_transition_action(
                    base,
                    owner_id,
                    validation_result.errors,
                    platform_version,
                );
            }
        }

        let (mut result, fee_result) = match transition {
            DocumentTransition::Transfer(transfer) => {
                // Contract moderation (protocol version 14): a barred identity receives nothing
                if let Some(error) = Self::contract_moderation_counterparty_gate(
                    drive,
                    block_info,
                    contract,
                    transfer.recipient_owner_id(),
                    ContractModerationCounterpartyRole::Recipient,
                    execution_context,
                    transaction,
                    platform_version,
                )? {
                    return Self::failed_per_transition_action(
                        base,
                        owner_id,
                        vec![error],
                        platform_version,
                    );
                }
                DocumentTransferTransitionAction::try_from_borrowed_document_transfer_transition(
                    transfer,
                    owner_id,
                    original_document.clone(),
                    block_info,
                    user_fee_increase,
                    |_identifier| Ok(data_contract_fetch_info.clone()),
                )?
            }
            DocumentTransition::UpdatePrice(update_price) => {
                DocumentUpdatePriceTransitionAction::try_from_borrowed_document_update_price_transition(
                    update_price,
                    owner_id,
                    original_document.clone(),
                    block_info,
                    user_fee_increase,
                    |_identifier| Ok(data_contract_fetch_info.clone()),
                )?
            }
            _ => {
                return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                    "the judged asset action arm transforms a transfer or a price update",
                )))
            }
        };
        execution_context.add_operation(ValidationOperation::PrecalculatedOperation(fee_result));

        // The `countOf` and `sumOf` totals the rules judging the change read, and the stored
        // version `$old.` reads, with the stored owner as the document's owner
        attach_property_constraint_reads(
            drive,
            contract,
            &mut result,
            Some(original_document),
            stored_owner_id,
            block_info,
            execution_context,
            transaction,
            platform_version,
        )?;

        // The document records who wrote this revision when that is not its owner, never the
        // editor of the stored one
        let editor_id = (owner_id != stored_owner_id).then_some(owner_id);
        if result.errors.is_empty() {
            match result.data.as_mut() {
                Some(BatchedTransitionAction::DocumentAction(
                    DocumentTransitionAction::TransferAction(transfer),
                )) => {
                    transfer.set_editor_id(editor_id);
                    transfer.set_stored_document(original_document.clone());
                }
                Some(BatchedTransitionAction::DocumentAction(
                    DocumentTransitionAction::UpdatePriceAction(update_price),
                )) => {
                    update_price.set_storage_holder_id(
                        storage_holders
                            .get(&original_document.id())
                            .copied()
                            .flatten(),
                    );
                    update_price.set_editor_id(editor_id);
                    update_price.set_stored_document(original_document.clone());
                }
                _ => {}
            }
        }
        Ok(result)
    }
}

/// Records on a purchase action in `result` the stored document it buys, which the permission
/// decision reads, and clears the editor the bought document records: the buyer, its new
/// owner, writes this revision.
pub(super) fn carry_purchased_document(
    result: &mut ConsensusValidationResult<BatchedTransitionAction>,
    replaced_documents: &[Document],
    document_id: Identifier,
) {
    if !result.errors.is_empty() {
        return;
    }
    if let Some(BatchedTransitionAction::DocumentAction(
        DocumentTransitionAction::PurchaseAction(purchase),
    )) = result.data.as_mut()
    {
        purchase.set_editor_id(None);
        if let Some(stored) = replaced_documents
            .iter()
            .find(|document| document.id() == document_id)
        {
            purchase.set_stored_document(stored.clone());
        }
    }
}
