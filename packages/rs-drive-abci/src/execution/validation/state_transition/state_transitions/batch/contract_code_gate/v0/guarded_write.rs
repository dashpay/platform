//! A write as a predicate is shown it.

use drive::state_transition_action::batch::batched_transition::document_transition::document_replace_transition_action::DocumentReplaceTransitionActionAccessorsV0;
use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::batch::state::v0::fetch_documents::fetch_document_with_id;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::document::{Document, DocumentV0};
use dpp::identifier::Identifier;
use dpp::smart_contract::abi::predicate::DocumentAction;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_create_transition_action::DocumentFromCreateTransitionAction;
use drive::state_transition_action::batch::batched_transition::document_transition::document_index_only_delete_transition_action::v0::DocumentIndexOnlyDeleteTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_purchase_transition_action::DocumentPurchaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_replace_transition_action::DocumentFromReplaceTransitionAction;
use drive::state_transition_action::batch::batched_transition::document_transition::document_transfer_transition_action::DocumentTransferTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_update_price_transition_action::DocumentUpdatePriceTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::DocumentTransitionAction;
use drive::state_transition_action::batch::batched_transition::token_transition::token_base_transition_action::TokenBaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::BatchedTransitionAction;

/// The document before and after a write.
pub(super) struct Documents {
    pub old: Option<Document>,
    pub new: Option<Document>,
}

/// The action a predicate is bound to. Erasing what is left of a deleted document is none of its
/// business.
pub(in crate::execution::validation::state_transition::state_transitions::batch::contract_code_gate) fn action_of(
    action: &DocumentTransitionAction,
) -> Option<DocumentAction> {
    match action {
        DocumentTransitionAction::CreateAction(_) => Some(DocumentAction::Create),
        DocumentTransitionAction::ReplaceAction(_) => Some(DocumentAction::Replace),
        DocumentTransitionAction::DeleteAction(_)
        | DocumentTransitionAction::IndexOnlyDeleteAction(_) => Some(DocumentAction::Delete),
        DocumentTransitionAction::TransferAction(_) => Some(DocumentAction::Transfer),
        DocumentTransitionAction::PurchaseAction(_) => Some(DocumentAction::Purchase),
        DocumentTransitionAction::UpdatePriceAction(_) => Some(DocumentAction::UpdatePrice),
        DocumentTransitionAction::EraseAction(_) => None,
    }
}

/// What an item of a batch is about.
pub(in crate::execution::validation::state_transition::state_transitions::batch::contract_code_gate)
struct Subject
<'a> {
    pub contract_id: Identifier,
    pub document_action: Option<&'a DocumentTransitionAction>,
    /// The contract whose token a document action costs, if it is another one.
    pub token_issuer_id: Option<Identifier>,
}

/// What the gate reads the state of contracts for. Nothing for the mere use of a nonce.
pub(in crate::execution::validation::state_transition::state_transitions::batch::contract_code_gate) fn subject_of(
    item: &BatchedTransitionAction,
) -> Result<Option<Subject<'_>>, Error> {
    let subject = match item {
        BatchedTransitionAction::DocumentAction(action) => {
            let contract_id = action.base().data_contract_id();
            Subject {
                contract_id,
                document_action: Some(action),
                token_issuer_id: action
                    .paying_token_issuer()?
                    .filter(|issuer_id| *issuer_id != contract_id),
            }
        }
        BatchedTransitionAction::TokenAction(action) => Subject {
            contract_id: action.base().data_contract_id(),
            document_action: None,
            token_issuer_id: None,
        },
        BatchedTransitionAction::BumpIdentityDataContractNonce(_) => return Ok(None),
    };
    Ok(Some(subject))
}

pub(super) fn documents_of(
    action: &DocumentTransitionAction,
    owner_id: Identifier,
    drive: &Drive,
    block_info: &BlockInfo,
    execution_context: &mut StateTransitionExecutionContext,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<Documents, Error> {
    let new = match action {
        DocumentTransitionAction::CreateAction(create) => Some(
            Document::try_from_create_transition_action(create, owner_id, platform_version)?,
        ),
        // The document stays with its owner, whoever is allowed to edit it.
        DocumentTransitionAction::ReplaceAction(replace) => {
            Some(Document::try_from_replace_transition_action(
                replace,
                replace.stored_owner_id().unwrap_or(owner_id),
                platform_version,
            )?)
        }
        DocumentTransitionAction::TransferAction(transfer) => Some(transfer.document().clone()),
        DocumentTransitionAction::PurchaseAction(purchase) => Some(purchase.document().clone()),
        DocumentTransitionAction::UpdatePriceAction(update) => Some(update.document().clone()),
        DocumentTransitionAction::DeleteAction(_)
        | DocumentTransitionAction::IndexOnlyDeleteAction(_)
        | DocumentTransitionAction::EraseAction(_) => None,
    };
    let old = match action {
        DocumentTransitionAction::CreateAction(_) => None,
        // Nothing is stored of such a document but its index entries, so the values its owner
        // had to name are all there is.
        DocumentTransitionAction::IndexOnlyDeleteAction(delete) => Some(Document::V0(DocumentV0 {
            id: delete.base().id(),
            owner_id,
            properties: delete.data().clone(),
            ..Default::default()
        })),
        _ => {
            let base = action.base();
            let fetch_info = base.data_contract_fetch_info();
            let contract = &fetch_info.contract;
            let stored = fetch_document_with_id(
                drive,
                contract,
                contract.document_type_for_name(base.document_type_name())?,
                base.id(),
                &block_info.epoch,
                execution_context,
                transaction,
                platform_version,
            )?;
            // The native rules read it already.
            Some(stored.ok_or(ExecutionError::CorruptedCodeExecution(
                "a write that was judged names a document that is stored",
            ))?)
        }
    };
    Ok(Documents { old, new })
}
