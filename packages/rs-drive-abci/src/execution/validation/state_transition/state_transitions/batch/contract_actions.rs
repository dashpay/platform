//! What the code of a contract does natively is judged as an item of a batch the contract would
//! own. Three things of a batch do not apply: no key signed it, no nonce orders it, and the
//! contract owes itself no action fee.

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::authorization::TransitionForm;
use crate::execution::validation::state_transition::batch::action_validation::document::document_create_transition_action::DocumentCreateTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::document::document_delete_transition_action::DocumentDeleteTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::document::document_replace_transition_action::DocumentReplaceTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::document::document_transfer_transition_action::DocumentTransferTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::token::token_base_transition_action::TokenBaseTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::token::token_config_update_transition_action::TokenConfigUpdateTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::token::token_transfer_transition_action::TokenTransferTransitionActionValidation;
use crate::execution::validation::state_transition::batch::transform_batch;
use crate::execution::validation::state_transition::common::validate_document_not_expired::validate_document_action_not_expired;
use crate::execution::validation::state_transition::processor::state::StateTransitionStateValidation;
use crate::execution::validation::state_transition::ValidationMode;
use crate::platform_types::platform::PlatformRef;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::basic::state_transition::StateTransitionMaxSizeExceededError;
use dpp::consensus::basic::BasicError;
use dpp::consensus::state::token::TokenNotTransferableError;
use dpp::data_contract::associated_token::token_configuration::accessors::v1::TokenConfigurationV1Getters;
use dpp::platform_value::BinaryData;
use dpp::prelude::{ConsensusValidationResult, Identifier};
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransition;
use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::batch::batched_transition::document_transition::DocumentTransitionAction;
use drive::state_transition_action::batch::batched_transition::token_transition::token_base_transition_action::TokenBaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::token_transition::TokenTransitionAction;
use drive::state_transition_action::batch::batched_transition::BatchedTransitionAction;
use drive::state_transition_action::batch::BatchTransitionAction;
use drive::state_transition_action::StateTransitionAction;

/// Judges one document or token action of a contract, in the state the call has built so far.
pub(in crate::execution) fn judge_contract_action<C: CoreRPCLike>(
    owner_id: Identifier,
    transition: BatchedTransition,
    platform: &PlatformRef<C>,
    block_info: &BlockInfo,
    execution_context: &mut StateTransitionExecutionContext,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
    let batch = batch_of(owner_id, transition);
    let mut prepared = prepare(
        &batch,
        platform,
        block_info,
        execution_context,
        transaction,
        platform_version,
    )?;
    if !prepared.is_valid() {
        return Ok(ConsensusValidationResult::new_with_errors(prepared.errors));
    }
    batch.validate_state(
        prepared.data.take().map(StateTransitionAction::BatchAction),
        platform,
        ValidationMode::Validator,
        block_info,
        execution_context,
        transaction,
    )
}

/// Judges a transfer of tokens a contract causes. It goes by the rules of any transfer but one:
/// its recipient may be a bucket, which is no identity, so whoever asks knows the recipient.
pub(in crate::execution) fn judge_token_transfer_of_contract<C: CoreRPCLike>(
    sender_id: Identifier,
    transition: BatchedTransition,
    platform: &PlatformRef<C>,
    block_info: &BlockInfo,
    execution_context: &mut StateTransitionExecutionContext,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
    let batch = batch_of(sender_id, transition);
    let prepared = prepare(
        &batch,
        platform,
        block_info,
        execution_context,
        transaction,
        platform_version,
    )?;
    if !prepared.is_valid() {
        return Ok(ConsensusValidationResult::new_with_errors(prepared.errors));
    }
    let action = prepared.into_data()?;
    for item in action.transitions() {
        let BatchedTransitionAction::TokenAction(TokenTransitionAction::TransferAction(transfer)) =
            item
        else {
            return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                "only a transfer of tokens is judged as one",
            )));
        };
        let result = transfer.validate_state_of_sender(
            &platform.into(),
            sender_id,
            block_info,
            execution_context,
            transaction,
            platform_version,
        )?;
        if !result.is_valid() {
            return Ok(ConsensusValidationResult::new_with_errors(result.errors));
        }
    }
    Ok(ConsensusValidationResult::new_with_data(
        StateTransitionAction::BatchAction(action),
    ))
}

fn batch_of(owner_id: Identifier, transition: BatchedTransition) -> BatchTransition {
    BatchTransition::V1(BatchTransitionV1 {
        owner_id,
        transitions: vec![transition],
        user_fee_increase: 0,
        signature_public_key_id: 0,
        signature: BinaryData::default(),
    })
}

fn prepare<C: CoreRPCLike>(
    batch: &BatchTransition,
    platform: &PlatformRef<C>,
    block_info: &BlockInfo,
    execution_context: &mut StateTransitionExecutionContext,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<BatchTransitionAction>, Error> {
    let basic = validate_basics(batch, platform_version)?;
    if !basic.is_valid() {
        return Ok(ConsensusValidationResult::new_with_errors(basic.errors));
    }
    let transformed = transform_batch(
        batch,
        TransitionForm::Legacy,
        platform,
        block_info,
        None,
        None,
        ValidationMode::Validator,
        execution_context,
        transaction,
    )?;
    if !transformed.is_valid() {
        return Ok(ConsensusValidationResult::new_with_errors(
            transformed.errors,
        ));
    }
    let StateTransitionAction::BatchAction(action) = transformed.into_data()? else {
        return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
            "a batch becomes a batch action",
        )));
    };
    for item in action.transitions() {
        let result = validate_structure(
            item,
            action.owner_id(),
            platform,
            block_info,
            execution_context,
            platform_version,
        )?;
        if !result.is_valid() {
            return Ok(ConsensusValidationResult::new_with_errors(result.errors));
        }
    }
    Ok(ConsensusValidationResult::new_with_data(action))
}

/// The checks that need nothing but the batch. What does not fit in a transaction is too large for
/// a contract too.
fn validate_basics(
    batch: &BatchTransition,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    let size = batch.serialize_to_bytes()?.len() as u64;
    let max_size = platform_version.system_limits.max_state_transition_size;
    if size > max_size {
        return Ok(SimpleConsensusValidationResult::new_with_error(
            BasicError::StateTransitionMaxSizeExceededError(
                StateTransitionMaxSizeExceededError::new(size, max_size),
            )
            .into(),
        ));
    }
    Ok(batch.validate_base_structure(platform_version)?)
}

/// The checks of a batch's items that need their contract and no state.
fn validate_structure<C>(
    item: &BatchedTransitionAction,
    owner_id: Identifier,
    platform: &PlatformRef<C>,
    block_info: &BlockInfo,
    execution_context: &mut StateTransitionExecutionContext,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    match item {
        BatchedTransitionAction::DocumentAction(action) => {
            let expired = validate_document_action_not_expired(action, block_info)?;
            if !expired.is_valid() {
                return Ok(expired);
            }
            match action {
                DocumentTransitionAction::CreateAction(create) => create.validate_structure(
                    owner_id,
                    block_info,
                    platform.config.network,
                    platform_version,
                ),
                DocumentTransitionAction::ReplaceAction(replace) => {
                    replace.validate_structure(owner_id, platform_version)
                }
                DocumentTransitionAction::DeleteAction(delete) => {
                    delete.validate_structure(platform_version)
                }
                DocumentTransitionAction::TransferAction(transfer) => {
                    transfer.validate_structure(owner_id, platform_version)
                }
                DocumentTransitionAction::PurchaseAction(_)
                | DocumentTransitionAction::UpdatePriceAction(_)
                | DocumentTransitionAction::EraseAction(_)
                | DocumentTransitionAction::IndexOnlyDeleteAction(_) => Err(unsupported()),
            }
        }
        BatchedTransitionAction::TokenAction(action) => {
            let result = action.base().validate_structure(platform_version)?;
            if !result.is_valid() {
                return Ok(result);
            }
            match action {
                TokenTransitionAction::TransferAction(_)
                    if !action.base().token_configuration()?.is_transferable() =>
                {
                    Ok(SimpleConsensusValidationResult::new_with_error(
                        TokenNotTransferableError::new(
                            action.base().token_id(),
                            "a token transfer".to_string(),
                        )
                        .into(),
                    ))
                }
                TokenTransitionAction::ConfigUpdateAction(update) => {
                    update.validate_structure(execution_context, platform_version)
                }
                _ => Ok(result),
            }
        }
        BatchedTransitionAction::BumpIdentityDataContractNonce(_)
        | BatchedTransitionAction::ShareAction(_) => Err(unsupported()),
    }
}

fn unsupported() -> Error {
    Error::Execution(ExecutionError::CorruptedCodeExecution(
        "a contract has no way to ask for this action",
    ))
}
