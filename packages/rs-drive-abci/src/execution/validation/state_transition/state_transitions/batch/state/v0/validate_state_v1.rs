use dpp::block::block_info::BlockInfo;
use dpp::consensus::ConsensusError;
use dpp::consensus::state::state_error::StateError;
use dpp::prelude::ConsensusValidationResult;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::StateTransitionOwned;
use drive::state_transition_action::StateTransitionAction;
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::batch::batched_transition::BatchedTransitionAction;
use drive::state_transition_action::batch::batched_transition::document_transition::DocumentTransitionAction;
use drive::state_transition_action::batch::batched_transition::token_transition::TokenTransitionAction;
use drive::state_transition_action::batch::BatchTransitionAction;
use drive::state_transition_action::system::bump_identity_data_contract_nonce_action::BumpIdentityDataContractNonceAction;
use crate::error::Error;
use crate::error::execution::ExecutionError;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::batch::action_validation::document::document_shielded_token_payment::state_v1::validate_document_shielded_token_payment;
use crate::execution::validation::state_transition::batch::action_validation::document::document_create_transition_action::DocumentCreateTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::document::document_delete_transition_action::DocumentDeleteTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::document::document_erase_transition_action::DocumentEraseTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::document::document_index_only_delete_transition_action::DocumentIndexOnlyDeleteTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::document::document_purchase_transition_action::DocumentPurchaseTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::document::document_replace_transition_action::DocumentReplaceTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::document::document_transfer_transition_action::DocumentTransferTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::document::document_update_price_transition_action::DocumentUpdatePriceTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::token::token_burn_transition_action::TokenBurnTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::token::token_claim_transition_action::TokenClaimTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::token::token_config_update_transition_action::TokenConfigUpdateTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::token::token_destroy_frozen_funds_transition_action::TokenDestroyFrozenFundsTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::token::token_direct_purchase_transition_action::TokenDirectPurchaseTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::token::token_emergency_action_transition_action::TokenEmergencyActionTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::token::token_freeze_transition_action::TokenFreezeTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::token::token_mint_transition_action::TokenMintTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::token::token_set_price_for_direct_purchase_transition_action::TokenSetPriceForDirectPurchaseTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::token::token_transfer_transition_action::TokenTransferTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::token::token_unfreeze_transition_action::TokenUnfreezeTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::token::token_shield_transition_action::TokenShieldTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::token::token_shielded_transfer_transition_action::TokenShieldedTransferTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::token::token_unshield_transition_action::TokenUnshieldTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::token::token_mint_to_pool_transition_action::TokenMintToPoolTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::token::token_burn_from_pool_transition_action::TokenBurnFromPoolTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::token::token_claim_to_pool_transition_action::TokenClaimToPoolTransitionActionValidation;
use crate::execution::validation::state_transition::batch::action_validation::token::token_direct_purchase_to_pool_transition_action::TokenDirectPurchaseToPoolTransitionActionValidation;
use crate::execution::validation::state_transition::batch::data_triggers::{data_trigger_bindings_list, DataTriggerExecutionContext, DataTriggerExecutor};
use crate::execution::validation::state_transition::batch::state::v0::accepted_token_pool_nullifiers::{AcceptedTokenPoolNullifiers, TokenPoolNullifiers};
use crate::execution::validation::state_transition::batch::state::v0::added_moderator_cap::AddedModeratorCap;
use crate::execution::validation::state_transition::batch::state::v0::consumed_documents::ConsumedDocuments;
use crate::execution::validation::state_transition::batch::state::v0::index_only_batch_entries::IndexOnlyBatchEntries;
use crate::execution::validation::state_transition::batch::state::v0::moderators_pot_settle::ModeratorsPotSettles;
use crate::execution::validation::state_transition::batch::state::v0::seated_charter_reads::SeatedCharterReads;
use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_create_transition_action::DocumentCreateTransitionActionAccessorsV0;
use crate::platform_types::platform::{PlatformStateRef};

use crate::execution::validation::state_transition::authorization::{
    BatchMemberAuthorization, ExecutionInput, StateTransitionAuthorization, TransitionForm,
};
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::{
    document_transition::DocumentTransitionV0Methods, token_transition::TokenTransitionV0Methods,
    BatchedTransitionRef,
};

/// Legacy batches keep generation zero's state reads and paid witness checks.
/// Split batches have already authorized every bundle. Compare the resolved public
/// inputs with the execution input even when replaying without witnesses.
#[allow(clippy::too_many_arguments)]
pub(in crate::execution::validation::state_transition::state_transitions::batch) fn validate_state_v1(
    batch: &BatchTransition,
    input: &ExecutionInput,
    authorization: &dyn StateTransitionAuthorization,
    mut state_transition_action: BatchTransitionAction,
    platform: &PlatformStateRef,
    block_info: &BlockInfo,
    execution_context: &mut StateTransitionExecutionContext,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
    let mut validation_result = ConsensusValidationResult::<StateTransitionAction>::new();

    let owner_id = state_transition_action.owner_id();

    let mut validated_transitions = vec![];
    let mut accepted_token_pool_nullifiers = AcceptedTokenPoolNullifiers::default();

    let data_trigger_bindings = if platform.config.execution.use_document_triggers {
        data_trigger_bindings_list(platform_version)?
    } else {
        vec![]
    };

    // The entries every accepted indexOnly create of THIS batch writes.
    // The per-create state probe reads committed state, which none of
    // the batch's own creates have reached yet, and the batch applies as
    // one grove batch where a second insert at the same path and key
    // silently replaces the first — see `index_only_batch_entries`.
    let mut index_only_batch_entries = IndexOnlyBatchEntries::default();

    // The additions to each seated moderation charter this batch was accepted for, which
    // the charter's cap counts beside those in state. Only a create of the moderation
    // charters contract's `addedModerator` is counted, and that contract is in state from
    // protocol version 14 only, so no earlier batch takes this path.
    let mut added_moderator_cap = AddedModeratorCap::default();

    // The settles of moderators pots this batch forces: a change of a seated moderation
    // team pays the target's pot out to the team as it was first. Only a create or a
    // delete of the moderation charters contract's team changes takes this path, and that
    // contract is in state from protocol version 14 only, so no earlier batch does.
    let mut moderators_pot_settles = ModeratorsPotSettles::default();
    // The seated charters those two read, each read once per batch.
    let mut seated_charter_reads = SeatedCharterReads::default();

    // The commitments this batch's creates consume, which no other write of the batch may
    // touch. Only a create revealing a commitment through a `refersTo` lookup, the
    // reference declaring `consume`, records one, and only the protocol version 14 parser
    // produces such a lookup, so no earlier batch takes this path.
    let mut consumed_documents =
        ConsumedDocuments::for_batch(state_transition_action.transitions());

    // The transformer groups documents by contract and type, then tokens by contract,
    // preserving order within each group. Witnesses stay in the original signed order.
    let mut indices: Vec<_> = batch
        .transitions_iter()
        .enumerate()
        .map(|(index, member)| {
            let key = match member {
                BatchedTransitionRef::Document(doc) => (
                    false,
                    doc.data_contract_id(),
                    doc.document_type_name().as_str(),
                ),
                BatchedTransitionRef::Token(token) => (true, token.data_contract_id(), ""),
            };
            (key, index)
        })
        .collect();
    indices.sort_by_key(|(key, _)| *key);
    if indices.len() != state_transition_action.transitions().len() {
        return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
            "batch members and transformed actions differ in count",
        )));
    }
    for ((_, index), transition) in indices
        .into_iter()
        .zip(state_transition_action.transitions_take())
    {
        // Pruned replay skips witness authorization but must still check the applied
        // public inputs against the same original member as a complete pair.
        let member = BatchMemberAuthorization {
            index,
            authorization: match input.form() {
                TransitionForm::Legacy => authorization,
                TransitionForm::Split => batch,
            },
        };
        let mut transition = match (
            transition,
            input.group_actions_digests().get(&index).copied(),
        ) {
            (
                BatchedTransitionAction::TokenAction(TokenTransitionAction::MintToPoolAction(
                    action,
                )),
                Some(digest),
            ) => BatchedTransitionAction::TokenAction(TokenTransitionAction::MintToPoolAction(
                action.with_group_actions_digest(digest),
            )),
            (
                BatchedTransitionAction::TokenAction(TokenTransitionAction::BurnFromPoolAction(
                    action,
                )),
                Some(digest),
            ) => BatchedTransitionAction::TokenAction(TokenTransitionAction::BurnFromPoolAction(
                action.with_group_actions_digest(digest),
            )),
            (transition, None) => transition,
            (_, Some(_)) => {
                return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                    "group actions digest belongs to a different batch member",
                )))
            }
        };
        // The commitments a create of this transition reveals and consumes
        let mut create_consumptions = Vec::new();
        // Borrowed mutably so a contested create's validation can settle the fund it pays
        // (document create state validation 2, protocol version 14); earlier versions of
        // every validation below read the action only
        let mut transition_validation_result = match &mut transition {
            BatchedTransitionAction::DocumentAction(document_action) => match document_action {
                DocumentTransitionAction::CreateAction(create_action) => create_action
                    .validate_state(
                        platform,
                        owner_id,
                        block_info,
                        &mut create_consumptions,
                        execution_context,
                        transaction,
                        platform_version,
                    )?,
                DocumentTransitionAction::ReplaceAction(replace_action) => replace_action
                    .validate_state(
                        platform,
                        owner_id,
                        block_info,
                        execution_context,
                        transaction,
                        platform_version,
                    )?,
                DocumentTransitionAction::TransferAction(transfer_action) => transfer_action
                    .validate_state(
                        platform,
                        owner_id,
                        block_info,
                        execution_context,
                        transaction,
                        platform_version,
                    )?,
                DocumentTransitionAction::DeleteAction(delete_action) => delete_action
                    .validate_state(
                        platform,
                        owner_id,
                        block_info,
                        execution_context,
                        transaction,
                        platform_version,
                    )?,
                DocumentTransitionAction::UpdatePriceAction(update_price_action) => {
                    update_price_action.validate_state(
                        platform,
                        owner_id,
                        block_info,
                        execution_context,
                        transaction,
                        platform_version,
                    )?
                }
                DocumentTransitionAction::PurchaseAction(purchase_action) => purchase_action
                    .validate_state(
                        platform,
                        owner_id,
                        block_info,
                        execution_context,
                        transaction,
                        platform_version,
                    )?,
                // Protocols through 14 publish no erase bounds, so their accepted batches
                // never reach this arm.
                DocumentTransitionAction::EraseAction(erase_action) => erase_action
                    .validate_state(
                        platform,
                        owner_id,
                        block_info,
                        execution_context,
                        transaction,
                        platform_version,
                    )?,
                DocumentTransitionAction::IndexOnlyDeleteAction(index_only_delete_action) => {
                    index_only_delete_action.validate_state(
                        platform,
                        owner_id,
                        block_info,
                        execution_context,
                        transaction,
                        platform_version,
                    )?
                }
            },
            BatchedTransitionAction::TokenAction(token_action) => match token_action {
                TokenTransitionAction::BurnAction(burn_action) => burn_action.validate_state(
                    platform,
                    owner_id,
                    block_info,
                    execution_context,
                    transaction,
                    platform_version,
                )?,
                TokenTransitionAction::MintAction(mint_action) => mint_action.validate_state(
                    platform,
                    owner_id,
                    block_info,
                    execution_context,
                    transaction,
                    platform_version,
                )?,
                TokenTransitionAction::TransferAction(transfer_action) => transfer_action
                    .validate_state(
                        platform,
                        owner_id,
                        block_info,
                        execution_context,
                        transaction,
                        platform_version,
                    )?,
                TokenTransitionAction::FreezeAction(freeze_action) => freeze_action
                    .validate_state(
                        platform,
                        owner_id,
                        block_info,
                        execution_context,
                        transaction,
                        platform_version,
                    )?,
                TokenTransitionAction::UnfreezeAction(unfreeze_action) => unfreeze_action
                    .validate_state(
                        platform,
                        owner_id,
                        block_info,
                        execution_context,
                        transaction,
                        platform_version,
                    )?,
                TokenTransitionAction::EmergencyActionAction(emergency_action_action) => {
                    emergency_action_action.validate_state(
                        platform,
                        owner_id,
                        block_info,
                        execution_context,
                        transaction,
                        platform_version,
                    )?
                }
                TokenTransitionAction::DestroyFrozenFundsAction(destroy_frozen_funds_action) => {
                    destroy_frozen_funds_action.validate_state(
                        platform,
                        owner_id,
                        block_info,
                        execution_context,
                        transaction,
                        platform_version,
                    )?
                }
                TokenTransitionAction::ConfigUpdateAction(config_update_action) => {
                    config_update_action.validate_state(
                        platform,
                        owner_id,
                        block_info,
                        execution_context,
                        transaction,
                        platform_version,
                    )?
                }
                TokenTransitionAction::ClaimAction(claim_action) => claim_action.validate_state(
                    platform,
                    owner_id,
                    block_info,
                    execution_context,
                    transaction,
                    platform_version,
                )?,
                TokenTransitionAction::DirectPurchaseAction(direct_purchase_action) => {
                    direct_purchase_action.validate_state(
                        platform,
                        owner_id,
                        block_info,
                        execution_context,
                        transaction,
                        platform_version,
                    )?
                }
                TokenTransitionAction::SetPriceForDirectPurchaseAction(
                    set_price_for_direct_purchase_action,
                ) => set_price_for_direct_purchase_action.validate_state(
                    platform,
                    owner_id,
                    block_info,
                    execution_context,
                    transaction,
                    platform_version,
                )?,
                TokenTransitionAction::ShieldAction(shield_action) => shield_action
                    .validate_state(
                        platform,
                        owner_id,
                        block_info,
                        execution_context,
                        member,
                        transaction,
                        platform_version,
                    )?,
                TokenTransitionAction::UnshieldAction(unshield_action) => unshield_action
                    .validate_state(
                        platform,
                        owner_id,
                        block_info,
                        execution_context,
                        member,
                        transaction,
                        platform_version,
                    )?,
                TokenTransitionAction::ShieldedTransferAction(shielded_transfer_action) => {
                    shielded_transfer_action.validate_state(
                        platform,
                        owner_id,
                        block_info,
                        execution_context,
                        member,
                        transaction,
                        platform_version,
                    )?
                }
                TokenTransitionAction::MintToPoolAction(mint_to_pool_action) => mint_to_pool_action
                    .validate_state(
                        platform,
                        owner_id,
                        block_info,
                        execution_context,
                        member,
                        transaction,
                        platform_version,
                    )?,
                TokenTransitionAction::BurnFromPoolAction(burn_from_pool_action) => {
                    burn_from_pool_action.validate_state(
                        platform,
                        owner_id,
                        block_info,
                        execution_context,
                        member,
                        transaction,
                        platform_version,
                    )?
                }
                TokenTransitionAction::ClaimToPoolAction(claim_to_pool_action) => {
                    claim_to_pool_action.validate_state(
                        platform,
                        owner_id,
                        block_info,
                        execution_context,
                        member,
                        transaction,
                        platform_version,
                    )?
                }
                TokenTransitionAction::DirectPurchaseToPoolAction(
                    direct_purchase_to_pool_action,
                ) => direct_purchase_to_pool_action.validate_state(
                    platform,
                    owner_id,
                    block_info,
                    execution_context,
                    member,
                    transaction,
                    platform_version,
                )?,
            },
            BatchedTransitionAction::BumpIdentityDataContractNonce(_) => {
                return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                    "we should never start with a bump identity data contract nonce",
                )));
            }
        };

        // A document whose token cost is paid out of the token's shielded pool: the pool
        // side and the bundle are validated once the document action itself is valid.
        if transition_validation_result.is_valid() {
            if let BatchedTransitionAction::DocumentAction(document_action) = &transition {
                if let Some(payment) = document_action.base().shielded_token_payment() {
                    transition_validation_result = validate_document_shielded_token_payment(
                        document_action.base(),
                        payment,
                        platform,
                        owner_id,
                        block_info,
                        execution_context,
                        member,
                        transaction,
                        platform_version,
                    )?;
                }
            }
        }

        // Every production version selecting this generation caps batches at one before
        // block state validation. Comparing only with earlier accepted writers therefore
        // sees an empty set there and adds no action, error or billed operation.
        let pool_nullifiers = transition_validation_result
            .is_valid()
            .then(|| TokenPoolNullifiers::for_transition(&transition))
            .flatten();
        if let Some(candidate) = &pool_nullifiers {
            if let Some(error) = accepted_token_pool_nullifiers.check(candidate) {
                transition_validation_result.add_error(error);
            }
        }

        if !transition_validation_result.is_valid() {
            // If a state transition isn't valid we still need to bump the identity data contract nonce
            validation_result.add_errors(transition_validation_result.errors);
            validated_transitions.push(BatchedTransitionAction::BumpIdentityDataContractNonce(
                BumpIdentityDataContractNonceAction::try_from_batched_transition_action(
                    transition,
                    owner_id,
                    state_transition_action.user_fee_increase(),
                )?,
            ));
            continue;
        }

        if platform.config.execution.use_document_triggers {
            if let BatchedTransitionAction::DocumentAction(document_transition) = &transition {
                // Triggers bill into the processor's execution context.
                let owner_id_value = batch.owner_id();
                let mut data_trigger_execution_context = DataTriggerExecutionContext {
                    platform,
                    block_info,
                    transaction,
                    owner_id: &owner_id_value,
                    state_transition_execution_context: execution_context,
                };
                let data_trigger_execution_result = document_transition
                    .validate_with_data_triggers(
                        &data_trigger_bindings,
                        &mut data_trigger_execution_context,
                        platform_version,
                    )?;

                if !data_trigger_execution_result.is_valid() {
                    // If a state transition isn't valid because of data triggers we still need
                    // to bump the identity data contract nonce
                    let consensus_errors: Vec<ConsensusError> = data_trigger_execution_result
                        .errors
                        .into_iter()
                        .map(|e| ConsensusError::StateError(StateError::DataTriggerError(e)))
                        .collect();
                    validation_result.add_errors(consensus_errors);
                    validated_transitions
                            .push(BatchedTransitionAction::BumpIdentityDataContractNonce(
                                BumpIdentityDataContractNonceAction::from_borrowed_document_base_transition_action(
                                    document_transition.base(),
                                    owner_id,
                                    state_transition_action.user_fee_increase(),
                                ),
                            ));
                    continue;
                }
            }
        }

        // An accepted indexOnly create claims the entries it writes for
        // the rest of the batch; a later create addressing any of them
        // is refused here exactly as the state probe refuses the same
        // collision against committed state. Only reachable for PV14+
        // contracts (`index_only()` cannot be true below that), so no
        // historical batch takes this path.
        if let BatchedTransitionAction::DocumentAction(DocumentTransitionAction::CreateAction(
            create_action,
        )) = &transition
        {
            // A create consumes the commitments it revealed with it, unless another
            // write of the batch touches one: the whole batch applies as one grove
            // batch. Checked before the trackers below record the create, and
            // recorded once they all accepted it, so a refused create claims nothing
            if !create_consumptions.is_empty() {
                let consumed_result = consumed_documents.validate(
                    create_action.base().data_contract_id(),
                    &create_consumptions,
                );
                if !consumed_result.is_valid() {
                    validation_result.add_errors(consumed_result.errors);
                    validated_transitions
                            .push(BatchedTransitionAction::BumpIdentityDataContractNonce(
                                BumpIdentityDataContractNonceAction::from_borrowed_document_base_transition_action(
                                    create_action.base(),
                                    owner_id,
                                    state_transition_action.user_fee_increase(),
                                ),
                            ));
                    continue;
                }
            }

            let batch_entries_result = index_only_batch_entries.validate_and_record_create(
                create_action,
                owner_id,
                platform_version,
            )?;
            if !batch_entries_result.is_valid() {
                validation_result.add_errors(batch_entries_result.errors);
                validated_transitions
                        .push(BatchedTransitionAction::BumpIdentityDataContractNonce(
                            BumpIdentityDataContractNonceAction::from_borrowed_document_base_transition_action(
                                create_action.base(),
                                owner_id,
                                state_transition_action.user_fee_increase(),
                            ),
                        ));
                continue;
            }

            // A seated moderation team's leader adds at most the target's
            // `maxAddedModerators` members: a count the schema can not express.
            let cap_result = added_moderator_cap.validate_and_record_create(
                create_action,
                &mut seated_charter_reads,
                platform,
                block_info,
                execution_context,
                transaction,
                platform_version,
            )?;
            if !cap_result.is_valid() {
                validation_result.add_errors(cap_result.errors);
                validated_transitions
                        .push(BatchedTransitionAction::BumpIdentityDataContractNonce(
                            BumpIdentityDataContractNonceAction::from_borrowed_document_base_transition_action(
                                create_action.base(),
                                owner_id,
                                state_transition_action.user_fee_increase(),
                            ),
                        ));
                continue;
            }
        }

        // The accepted create's consumptions, recorded for the rest of the batch and
        // deleted with it
        if !create_consumptions.is_empty() {
            if let BatchedTransitionAction::DocumentAction(
                DocumentTransitionAction::CreateAction(create_action),
            ) = &mut transition
            {
                consumed_documents.record(
                    create_action.base().data_contract_id(),
                    &create_consumptions,
                );
                create_action.set_consumed_documents(
                    create_consumptions
                        .into_iter()
                        .map(|consumption| consumption.document)
                        .collect(),
                );
            }
        }

        // A change of a seated moderation team settles the team's moderators pot first.
        moderators_pot_settles.settle_before_team_change(
            &transition,
            &mut seated_charter_reads,
            platform,
            block_info,
            execution_context,
            transaction,
            platform_version,
        )?;

        if let Some(candidate) = pool_nullifiers {
            accepted_token_pool_nullifiers.record(candidate);
        }
        validated_transitions.push(transition);
    }

    state_transition_action.set_transitions(validated_transitions);
    state_transition_action
        .set_moderators_pot_settlements(moderators_pot_settles.into_settlements());

    validation_result.set_data(state_transition_action.into());

    Ok(validation_result)
}
