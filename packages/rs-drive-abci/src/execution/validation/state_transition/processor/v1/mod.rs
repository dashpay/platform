use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::validation::state_transition::batch::{prepare_batch_action, transform_batch, validate_batch_basic_structure, validate_batch_state};
use crate::execution::types::contract_work::ContractWork;
use crate::execution::types::execution_event::ExecutionEvent;
use crate::execution::types::state_transition_execution_context::{StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0};
use crate::execution::validation::state_transition::address_funding_from_asset_lock::StateTransitionAddressFundingFromAssetLockTransitionActionTransformer;
use crate::execution::validation::state_transition::authorization::{
    ExecutionInput, IdentitySignatureAuthorization, ProofOfPossessionMessage, StateTransitionAuthorization, TransitionForm,
};
use crate::execution::validation::state_transition::common::validate_state_transition_identity_signed::ValidateStateTransitionIdentitySignature;
use crate::execution::validation::state_transition::identity_create::StateTransitionActionTransformerForIdentityCreateTransitionV0;
use crate::execution::validation::state_transition::identity_credit_withdrawal::signature_purpose_matches_requirements::IdentityCreditWithdrawalStateTransitionSignaturePurposeMatchesRequirementsValidation;
use crate::execution::validation::state_transition::identity_top_up::StateTransitionIdentityTopUpTransitionActionTransformer;
use crate::execution::validation::state_transition::processor::address_balances_and_nonces::StateTransitionAddressBalancesAndNoncesValidation;
use crate::execution::validation::state_transition::identity_create_from_addresses::StateTransitionStructureKnownInStateValidationForIdentityCreateFromAddressesTransitionV0;
use crate::execution::validation::state_transition::identity_create::StateTransitionStructureKnownInStateValidationForIdentityCreateTransitionV0;
use crate::execution::validation::state_transition::identity_update::StateTransitionAdvancedStructureValidationForIdentityUpdateTransition;
use crate::execution::validation::state_transition::processor::address_witnesses::{
    validate_address_witnesses, AddressWitnessesToCheck,
    StateTransitionHasAddressWitnessValidationV0,
};
use crate::execution::validation::state_transition::processor::addresses_minimum_balance::StateTransitionAddressesMinimumBalanceValidationV0;
use crate::execution::validation::state_transition::processor::advanced_structure_with_state::StateTransitionStructureKnownInStateValidationV0;
use crate::execution::validation::state_transition::processor::advanced_structure_without_state::StateTransitionAdvancedStructureValidationV0;
use crate::execution::validation::state_transition::processor::basic_structure::StateTransitionBasicStructureValidationV0;
use crate::execution::validation::state_transition::processor::emergency_switches::StateTransitionEmergencySwitchValidationV0;
use crate::execution::validation::state_transition::processor::identity_balance::StateTransitionIdentityBalanceValidationV0;
use crate::execution::validation::state_transition::processor::identity_based_signature::StateTransitionIdentityBasedSignatureValidationV0;
use crate::execution::validation::state_transition::processor::identity_nonces::{
    StateTransitionHasIdentityNonceValidationV0, StateTransitionIdentityNonceValidationV0,
};
use crate::execution::validation::state_transition::processor::is_allowed::StateTransitionIsAllowedValidationV0;
use crate::execution::validation::state_transition::processor::prefunded_specialized_balance::StateTransitionPrefundedSpecializedBalanceValidationV0;
use crate::execution::validation::state_transition::processor::state::StateTransitionStateValidation;
use crate::execution::validation::state_transition::processor::traits::shielded_proof::{
    validate_shielded_proof, ShieldedProofToCheck, StateTransitionHasShieldedProofValidationV0,
    StateTransitionShieldedMinimumFeeValidationV0,
};
use crate::execution::validation::state_transition::shield_from_asset_lock::{
    transform_shield_from_asset_lock_into_action, ShieldFromAssetLockToTransform,
};
use crate::execution::validation::state_transition::shield_from_identity::{
    transform_shield_from_identity_into_action, ShieldFromIdentityToTransform,
};
use crate::execution::validation::state_transition::transformer::StateTransitionSignerAwareActionTransformer;
use crate::execution::validation::state_transition::ValidationMode;
use crate::platform_types::platform::PlatformRef;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::rpc::core::CoreRPCLike;
use dpp::fee::archive_fee::ArchiveBytes;
use dpp::address_funds::PlatformAddress;
use dpp::block::block_info::BlockInfo;
use dpp::dashcore::Network;
use dpp::fee::Credits;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::PartialIdentity;
use dpp::prelude::{AddressNonce, ConsensusValidationResult};
use dpp::serialization::Signable;
use dpp::state_transition::split_form::{split_signed_part, DeclaredWitnessBytes};
use dpp::state_transition::StateTransition;
use dpp::version::{DefaultForPlatformVersion, PlatformVersion};
use dpp::ProtocolError;
use drive::drive::Drive;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::StateTransitionAction;
use std::borrow::Cow;
use std::collections::BTreeMap;

#[cfg(test)]
pub(in crate::execution::validation::state_transition) mod address_witness_and_proof_tests;
#[cfg(test)]
pub(in crate::execution::validation::state_transition) mod shielded_tests;
#[cfg(test)]
pub(in crate::execution) mod tests;

/// Processes a state transition in the legacy form, which carries its witness: the transition
/// itself is the input of the authorization step, and its copy without the witness the input
/// of execution.
pub(super) fn process_state_transition_v1<'a, C: CoreRPCLike>(
    platform: &'a PlatformRef<C>,
    block_info: &BlockInfo,
    state_transition: StateTransition,
    archive_bytes: ArchiveBytes,
    contract_work: &ContractWork,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<ExecutionEvent<'a>>, Error> {
    let execution_input = ExecutionInput::from_legacy_form(
        &state_transition,
        archive_bytes.tx_bytes,
        platform_version,
    )?
    .with_contract_work(contract_work.clone());
    execute_state_transition(
        platform,
        block_info,
        &execution_input,
        &state_transition,
        transaction,
        platform_version,
    )
}

/// State and metering shared by block execution and split admission. Only unpaid
/// refusals are possible before this point.
#[derive(Clone)]
pub(in crate::execution::validation::state_transition) struct PreExecution {
    pub(in crate::execution::validation::state_transition) maybe_identity: Option<PartialIdentity>,
    pub(in crate::execution::validation::state_transition) remaining_address_balances:
        Option<BTreeMap<PlatformAddress, (AddressNonce, Credits)>>,
    pub(in crate::execution::validation::state_transition) state_transition_execution_context:
        StateTransitionExecutionContext,
}

pub(in crate::execution::validation::state_transition) fn validate_before_proofs<C: CoreRPCLike>(
    platform: &PlatformRef<C>,
    block_info: &BlockInfo,
    execution_input: &ExecutionInput,
    authorization: &dyn StateTransitionAuthorization,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<PreExecution>, Error> {
    let state_transition = execution_input.state_transition();
    let mut state_transition_execution_context =
        StateTransitionExecutionContext::default_for_platform_version(platform_version)?;
    let declared = execution_input.declared_witness_bytes();
    state_transition_execution_context.set_archive_bytes(ArchiveBytes {
        tx_bytes: execution_input.tx_bytes(),
        declared_witness_bytes: declared.without_identity_key,
    });
    state_transition_execution_context.set_contract_work(execution_input.contract_work().clone());

    if state_transition.has_is_allowed_validation()? {
        let result = state_transition.validate_is_allowed(platform_version)?;

        if !result.is_valid() {
            return Ok(ConsensusValidationResult::new_with_errors(result.errors));
        }
    }

    // Identity create and the transitions paid from addresses or from the shielded pool have
    // no identity in the state yet
    let mut maybe_identity = if state_transition.uses_identity_in_state() {
        let result = if state_transition.validates_signature_based_on_identity_info() {
            validate_identity_signed_state_transition(
                state_transition,
                authorization,
                execution_input.split_transaction_len_if_split(),
                platform.drive,
                transaction,
                &mut state_transition_execution_context,
                platform_version,
            )
        } else {
            // An identity top up and an identity top up from addresses only read the identity
            state_transition.retrieve_identity_info(
                platform.drive,
                transaction,
                &mut state_transition_execution_context,
                platform_version,
            )
        }?;
        if !result.is_valid() {
            // An unauthorized transition, or one whose identity or key is missing, is refused
            // without a fee: it is most likely not from the identity. Proposers remove it from
            // the block and validators reject a block that holds it.
            return Ok(ConsensusValidationResult::new_with_errors(result.errors));
        }
        Some(result.into_data()?)
    } else {
        None
    };

    // The signing key fixes the one witness entry length the declarations leave open.
    // Bill the whole entry, including its length prefix, before any paid refusal.
    if declared.has_identity_key_slot {
        let signing_key = maybe_identity
            .as_ref()
            .and_then(|identity| {
                identity
                    .loaded_public_keys
                    .get(&state_transition.signature_public_key_id()?)
            })
            .ok_or(ExecutionError::CorruptedCodeExecution(
                "missing signing key for split identity slot",
            ))?;
        let identity_slot = DeclaredWitnessBytes {
            without_identity_key: 0,
            ..declared
        };
        state_transition_execution_context
            .add_declared_witness_bytes(identity_slot.total(Some(signing_key.key_type()))?)?;
    }

    // A paused or switched-off emergency switch refuses what it gates, without a fee. It reads
    // the type of the signing key the identity-signed check loaded.
    let result = state_transition.validate_emergency_switches(
        maybe_identity.as_ref(),
        platform.state,
        block_info.time_ms,
        platform_version,
    )?;
    if !result.is_valid() {
        return Ok(ConsensusValidationResult::new_with_errors(result.errors));
    }

    if state_transition.has_address_witness_validation(platform_version)? {
        let result = validate_address_witnesses(
            AddressWitnessesToCheck::ExecutionInput {
                execution_input,
                authorization,
            },
            platform.drive,
            transaction,
            &mut state_transition_execution_context,
            platform_version,
        )?;
        if !result.is_valid() {
            // Invalid witnesses are refused without a fee
            return Ok(ConsensusValidationResult::new_with_errors(result.errors));
        }
    }

    let remaining_address_balances =
        if state_transition.has_addresses_balances_and_nonces_validation() {
            // Every input address has enough balance and bumps its nonce
            let result = state_transition.validate_address_balances_and_nonces(
                platform.drive,
                &mut state_transition_execution_context,
                transaction,
                platform_version,
            )?;
            if !result.is_valid() {
                // A replayed input or an input short of balance is refused without a fee
                return Ok(ConsensusValidationResult::new_with_errors(result.errors));
            }
            Some(result.into_data()?)
        } else {
            None
        };

    if state_transition.has_identity_nonce_validation(platform_version)? {
        let result = state_transition.validate_identity_nonces(
            &platform.into(),
            platform.state.last_block_info(),
            transaction,
            &mut state_transition_execution_context,
            platform_version,
        )?;

        if !result.is_valid() {
            // A wrong nonce is refused without a fee, most likely a replay
            return Ok(ConsensusValidationResult::new_with_errors(result.errors));
        }
    }

    if state_transition.has_basic_structure_validation(platform_version) {
        let consensus_result = match state_transition {
            StateTransition::Batch(batch) => {
                validate_batch_basic_structure(batch, Some(execution_input), platform_version)?
            }
            _ => state_transition
                .validate_basic_structure(platform.config.network, platform_version)?,
        };

        if !consensus_result.is_valid() {
            return Ok(ConsensusValidationResult::new_with_errors(
                consensus_result.errors,
            ));
        }
    }

    // A transfer or a withdrawal from an identity is pre-checked for its amount and processing
    // fee, every other transition for the minimum balance of the version
    if state_transition.has_identity_minimum_balance_pre_check_validation() {
        let identity = maybe_identity
            .as_mut()
            .ok_or(ProtocolError::CorruptedCodeExecution(
                "identity must be known to validate the balance".to_string(),
            ))?;
        let result = state_transition.validate_identity_minimum_balance_pre_check(
            identity,
            execution_input.identity_archive_bytes(identity)?,
            platform_version,
        )?;

        if !result.is_valid() {
            return Ok(ConsensusValidationResult::new_with_errors(result.errors));
        }
    }

    // A transfer or a withdrawal from addresses leaves enough on its inputs for the fees
    if state_transition.has_addresses_minimum_balance_pre_check_validation() {
        let address_balances =
            remaining_address_balances
                .as_ref()
                .ok_or(ProtocolError::CorruptedCodeExecution(
                    "address balances must be known to validate the minimum balance".to_string(),
                ))?;
        let result = state_transition
            .validate_addresses_minimum_balance_pre_check(address_balances, platform_version)?;

        if !result.is_valid() {
            return Ok(ConsensusValidationResult::new_with_errors(result.errors));
        }
    }

    // A masternode vote is paid by its vote poll's prefunded specialized balance; one that fund
    // cannot cover is refused without a fee
    if state_transition.uses_prefunded_specialized_balance_for_payment() {
        let result = state_transition.validate_minimum_prefunded_specialized_balance_pre_check(
            platform.drive,
            transaction,
            &mut state_transition_execution_context,
            platform_version,
        )?;

        if !result.is_valid() {
            return Ok(ConsensusValidationResult::new_with_errors(result.errors));
        }
    }

    // The minimum fee of a shielded spend, cheaper than its proof, so checked first
    if state_transition.has_shielded_minimum_fee_validation() {
        // Shipped generations discard the byte charge, which is zero there.
        let result = state_transition.validate_minimum_shielded_fee(
            state_transition_execution_context.archive_fee(platform_version)?,
            platform_version,
        )?;
        if !result.is_valid() {
            return Ok(ConsensusValidationResult::new_with_errors(result.errors));
        }
    }

    Ok(ConsensusValidationResult::new_with_data(PreExecution {
        maybe_identity,
        remaining_address_balances,
        state_transition_execution_context,
    }))
}

/// The checks of generation 0, in its order, over a state transition without its witness.
///
/// Execution reads only `execution_input`. Where generation 0 verified a signature the
/// transition carries, execution reads what it is checked against, charges for checking it
/// and asks `authorization` to verify it, which answers valid or a refusal without a fee. So
/// every result, fee and refusal is generation 0's for a transition in the legacy form, and
/// nothing execution reaches depends on the witness: the identity signature (generation 3 of
/// the identity-signed check), the asset lock signature of an identity create, an identity
/// top up and an address funding from asset lock (generation 1 of their transforms), the
/// witnesses of the address inputs, charged by their declarations (generation 2 of the address
/// witness check), the proofs of possession of the keys an identity create, an identity
/// update and an identity create from addresses adds (generations 3, 2 and 2 of their advanced
/// structure validation), and the shielded bundles and proofs of possession of an identity
/// created from the shielded pool. Legacy shields from asset locks and identities pay a
/// penalty for a failed bundle in the transform. Split forms refuse a failed bundle without
/// a fee, in the asset lock transform after the funding checks or here before the identity
/// transform can charge for a nullifier. A legacy batch verifies each bundle at the end of
/// its member's state validation. A split batch verifies them together after the unpaid
/// pre-checks, before any paid outcome can be produced.
pub(in crate::execution) fn execute_state_transition<'a, C: CoreRPCLike>(
    platform: &'a PlatformRef<C>,
    block_info: &BlockInfo,
    execution_input: &ExecutionInput,
    authorization: &dyn StateTransitionAuthorization,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<ExecutionEvent<'a>>, Error> {
    let state_transition = execution_input.state_transition();
    let checked = validate_before_proofs(
        platform,
        block_info,
        execution_input,
        authorization,
        transaction,
        platform_version,
    )?;
    if !checked.is_valid() {
        return Ok(ConsensusValidationResult::new_with_errors(checked.errors));
    }
    let PreExecution {
        maybe_identity,
        remaining_address_balances,
        mut state_transition_execution_context,
    } = checked.into_data()?;

    // A split identity signature commits to the proof hash but not the bundle
    // signatures. Authorize the bundle before the transform can charge for a spent nullifier.
    if state_transition.has_shielded_proof_validation()
        || execution_input.has_split_batch_bundles()
        || (execution_input.form() == TransitionForm::Split
            && matches!(state_transition, StateTransition::ShieldFromIdentity(_)))
    {
        let result = validate_shielded_proof(
            ShieldedProofToCheck::ExecutionInput {
                execution_input,
                authorization,
            },
            platform_version,
        )?;
        if !result.is_valid() {
            return Ok(ConsensusValidationResult::<ExecutionEvent>::new_with_errors(result.errors));
        }
    }

    // A failure here bumps the identity nonces, except one the version refuses without a fee,
    // whose result carries no action
    if state_transition.has_advanced_structure_validation_without_state() {
        let identity = maybe_identity
            .as_ref()
            .ok_or(ProtocolError::CorruptedCodeExecution(
                "the identity should always be known on advanced structure validation".to_string(),
            ))?;
        let consensus_result = validate_advanced_structure(
            execution_input,
            authorization,
            identity,
            &mut state_transition_execution_context,
            platform_version,
        )?;

        if !consensus_result.is_valid() {
            return consensus_result.map_result(|action| {
                ExecutionEvent::create_from_state_transition_action(
                    action,
                    maybe_identity,
                    platform.state.last_committed_block_epoch_ref(),
                    state_transition_execution_context,
                    platform_version,
                )
            });
        }
    }

    let action = if state_transition.has_advanced_structure_validation_with_state() {
        let state_transition_action_result = transform_into_action(
            execution_input,
            authorization,
            platform,
            block_info,
            &remaining_address_balances,
            maybe_identity.as_ref(),
            ValidationMode::Validator,
            &mut state_transition_execution_context,
            transaction,
        )?;
        if !state_transition_action_result.is_valid_with_data() {
            return state_transition_action_result.map_result(|action| {
                ExecutionEvent::create_from_state_transition_action(
                    action,
                    maybe_identity,
                    platform.state.last_committed_block_epoch_ref(),
                    state_transition_execution_context,
                    platform_version,
                )
            });
        }
        let action = state_transition_action_result.into_data()?;

        let result = validate_advanced_structure_from_state(
            execution_input,
            authorization,
            block_info,
            platform.config.network,
            &action,
            maybe_identity.as_ref(),
            &mut state_transition_execution_context,
            platform_version,
        )?;
        if !result.is_valid() {
            return result.map_result(|action| {
                ExecutionEvent::create_from_state_transition_action(
                    action,
                    maybe_identity,
                    platform.state.last_committed_block_epoch_ref(),
                    state_transition_execution_context,
                    platform_version,
                )
            });
        }

        Some(action)
    } else {
        None
    };

    // An identity top up validates no state and returns the action that tops up
    let result = if let StateTransition::Batch(batch) = state_transition {
        let mut action = action;
        let positions = prepare_batch_action(batch, execution_input, action.as_mut())?;
        validate_batch_state(
            batch,
            execution_input.form(),
            &positions,
            authorization,
            action,
            &platform.into(),
            ValidationMode::Validator,
            block_info,
            &mut state_transition_execution_context,
            transaction,
            platform_version,
        )?
    } else if state_transition.has_state_validation() {
        state_transition.validate_state(
            action,
            platform,
            ValidationMode::Validator,
            block_info,
            &mut state_transition_execution_context,
            transaction,
        )?
    } else if let Some(action) = action {
        ConsensusValidationResult::new_with_data(action)
    } else {
        transform_into_action(
            execution_input,
            authorization,
            platform,
            block_info,
            &remaining_address_balances,
            maybe_identity.as_ref(),
            ValidationMode::Validator,
            &mut state_transition_execution_context,
            transaction,
        )?
    };

    result.map_result(|action| {
        ExecutionEvent::create_from_state_transition_action(
            action,
            maybe_identity,
            platform.state.last_committed_block_epoch_ref(),
            state_transition_execution_context,
            platform_version,
        )
    })
}

/// The identity-signed check of `state_transition`, requesting of the identity what each kind
/// needs, as `validate_identity_signed_state_transition` requests it, with the signature
/// verified by `authorization`. `split_transaction_len` is the length of the whole transaction
/// of a transition in the split form, and `None` for one in the legacy form.
pub(in crate::execution::validation::state_transition) fn validate_identity_signed_state_transition(
    state_transition: &StateTransition,
    authorization: &dyn IdentitySignatureAuthorization,
    split_transaction_len: Option<usize>,
    drive: &Drive,
    transaction: TransactionArg,
    execution_context: &mut StateTransitionExecutionContext,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<PartialIdentity>, Error> {
    let (request_balance, request_revision) = match state_transition {
        StateTransition::DataContractCreate(_)
        | StateTransition::DataContractUpdate(_)
        | StateTransition::IdentityCreditTransfer(_)
        | StateTransition::Batch(_)
        | StateTransition::ShieldFromIdentity(_)
        | StateTransition::IdentityCreditTransferToAddresses(_)
        | StateTransition::IdentityKeyLimitsUpdate(_)
        | StateTransition::ContractUserModeration(_)
        | StateTransition::ContractFeeClaim(_)
        | StateTransition::SmartContract(_)
        | StateTransition::IdentityCreditWithdrawal(_) => (true, false),
        StateTransition::IdentityUpdate(_) => (true, true),
        // Masternodes do not pay for their votes themselves
        StateTransition::MasternodeVote(_) => (false, false),
        StateTransition::IdentityCreate(_)
        | StateTransition::IdentityTopUp(_)
        | StateTransition::IdentityCreateFromAddresses(_)
        | StateTransition::IdentityTopUpFromAddresses(_)
        | StateTransition::AddressFundsTransfer(_)
        | StateTransition::AddressFundingFromAssetLock(_)
        | StateTransition::AddressCreditWithdrawal(_)
        | StateTransition::Shield(_)
        | StateTransition::ShieldedTransfer(_)
        | StateTransition::IdentityTopUpFromShieldedPool(_)
        | StateTransition::TokenShieldedTransferWithShieldedFee(_)
        | StateTransition::TokenUnshieldWithShieldedFee(_)
        | StateTransition::TokenPurchaseFromShieldedPool(_)
        | StateTransition::PrivateDocumentCreateFromShieldedPool(_)
        | StateTransition::Unshield(_)
        | StateTransition::ShieldFromAssetLock(_)
        | StateTransition::ShieldedWithdrawal(_)
        | StateTransition::IdentityCreateFromShieldedPool(_) => {
            return Ok(ConsensusValidationResult::new());
        }
    };

    let mut result = state_transition.validate_state_transition_identity_signed(
        drive,
        request_balance,
        request_revision,
        authorization,
        split_transaction_len,
        transaction,
        execution_context,
        platform_version,
    )?;

    if let StateTransition::IdentityCreditWithdrawal(credit_withdrawal) = state_transition {
        if let Some(identity) = result.data.as_ref().filter(|_| result.is_valid()) {
            let purpose_result = credit_withdrawal
                .validate_signature_purpose_matches_requirements(identity, platform_version)?;
            if !purpose_result.is_valid() {
                result.add_errors(purpose_result.errors);
            }
        }
    }

    Ok(result)
}

/// Bind proofs to the transition execution reads. Address inputs need the original
/// signed part because a joined P2SH witness cannot express a reduced check bound.
fn possession_message<'a>(
    execution_input: &'a ExecutionInput,
    platform_version: &PlatformVersion,
) -> Result<ProofOfPossessionMessage<'a>, Error> {
    let transition = execution_input.state_transition();
    let form = execution_input.form();
    let bytes = match form {
        TransitionForm::Legacy => Cow::Owned(transition.signable_bytes()?),
        TransitionForm::Split if transition.inputs().is_some() => {
            Cow::Borrowed(execution_input.split_signed_part()?)
        }
        TransitionForm::Split => Cow::Owned(split_signed_part(transition, platform_version)?),
    };
    Ok(ProofOfPossessionMessage { form, bytes })
}

/// The advanced structure validation of `state_transition` without state, with the proofs of
/// possession of the keys an identity update adds verified by `authorization`. Every other kind
/// is validated as generation 0 validates it.
pub(in crate::execution::validation::state_transition) fn validate_advanced_structure(
    execution_input: &ExecutionInput,
    authorization: &dyn StateTransitionAuthorization,
    identity: &PartialIdentity,
    execution_context: &mut StateTransitionExecutionContext,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
    let state_transition = execution_input.state_transition();
    match state_transition {
        StateTransition::IdentityUpdate(transition) => transition
            .validate_advanced_structure_for_identity_update_transition(
                possession_message(execution_input, platform_version)?,
                identity,
                authorization,
                execution_context,
                platform_version,
            ),
        _ => state_transition.validate_advanced_structure(
            identity,
            execution_context,
            platform_version,
        ),
    }
}

/// The advanced structure validation of `state_transition` with the state its action read,
/// with the proofs of possession of the keys an identity create or an identity create from
/// addresses adds verified by `authorization`. Every other kind is validated as generation 0
/// validates it.
#[allow(clippy::too_many_arguments)]
pub(in crate::execution::validation::state_transition) fn validate_advanced_structure_from_state(
    execution_input: &ExecutionInput,
    authorization: &dyn StateTransitionAuthorization,
    block_info: &BlockInfo,
    network: Network,
    action: &StateTransitionAction,
    maybe_identity: Option<&PartialIdentity>,
    execution_context: &mut StateTransitionExecutionContext,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
    let state_transition = execution_input.state_transition();
    match (state_transition, action) {
        (
            StateTransition::IdentityCreate(transition),
            StateTransitionAction::IdentityCreateAction(identity_create_action),
        ) => transition.validate_advanced_structure_from_state_for_identity_create_transition(
            identity_create_action,
            possession_message(execution_input, platform_version)?,
            authorization,
            execution_context,
            platform_version,
        ),
        (
            StateTransition::IdentityCreateFromAddresses(transition),
            StateTransitionAction::IdentityCreateFromAddressesAction(
                identity_create_from_addresses_action,
            ),
        ) => transition
            .validate_advanced_structure_from_state_for_identity_create_from_addresses_transition(
                identity_create_from_addresses_action,
                possession_message(execution_input, platform_version)?,
                authorization,
                execution_context,
                platform_version,
            ),
        // Any other pair, a mismatched one of these two kinds included, is refused there as
        // generation 0 refuses it
        _ => state_transition.validate_advanced_structure_from_state(
            block_info,
            network,
            action,
            maybe_identity,
            execution_context,
            platform_version,
        ),
    }
}

/// Transforms the execution input into an action. The transforms use `authorization` for
/// asset lock signatures, bundles funded by asset locks and legacy identity-funded bundles.
/// Block execution authorizes split identity-funded bundles before this
/// step. Admission can first refuse a spent nullifier without a charge.
#[allow(clippy::too_many_arguments)]
pub(in crate::execution::validation::state_transition) fn transform_into_action<C: CoreRPCLike>(
    execution_input: &ExecutionInput,
    authorization: &dyn StateTransitionAuthorization,
    platform: &PlatformRef<C>,
    block_info: &BlockInfo,
    remaining_address_balances: &Option<BTreeMap<PlatformAddress, (AddressNonce, Credits)>>,
    signer_identity: Option<&PartialIdentity>,
    validation_mode: ValidationMode,
    execution_context: &mut StateTransitionExecutionContext,
    transaction: TransactionArg,
) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
    let state_transition = execution_input.state_transition();
    match state_transition {
        StateTransition::IdentityCreate(transition) => transition
            .transform_into_action_for_identity_create_transition(
                platform,
                execution_input.asset_lock_signing_message()?,
                authorization,
                validation_mode,
                execution_context,
                transaction,
            ),
        StateTransition::IdentityTopUp(transition) => transition
            .transform_into_action_for_identity_top_up_transition(
                platform,
                execution_input.asset_lock_signing_message()?,
                authorization,
                validation_mode,
                execution_context,
                transaction,
            ),
        StateTransition::AddressFundingFromAssetLock(transition) => {
            let Some(remaining_address_balances) = remaining_address_balances else {
                return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                    "we must have remaining address input balances",
                )));
            };
            transition.transform_into_action_for_address_funding_from_asset_lock_transition(
                platform,
                execution_input.asset_lock_signing_message()?,
                remaining_address_balances.clone(),
                authorization,
                validation_mode,
                execution_context,
                transaction,
            )
        }
        StateTransition::ShieldFromAssetLock(_) => transform_shield_from_asset_lock_into_action(
            ShieldFromAssetLockToTransform::ExecutionInput {
                execution_input,
                authorization,
            },
            platform,
            validation_mode,
            execution_context,
            None,
            transaction,
        ),
        StateTransition::ShieldFromIdentity(_) => transform_shield_from_identity_into_action(
            ShieldFromIdentityToTransform::ExecutionInput {
                execution_input,
                authorization,
            },
            platform,
            block_info,
            execution_context,
            None,
            transaction,
        ),
        StateTransition::Batch(batch) => transform_batch(
            batch,
            execution_input.form(),
            platform,
            block_info,
            signer_identity,
            None,
            validation_mode,
            execution_context,
            transaction,
        ),
        _ => state_transition.transform_into_action_for_signer(
            platform,
            block_info,
            remaining_address_balances,
            signer_identity,
            validation_mode,
            execution_context,
            transaction,
        ),
    }
}
