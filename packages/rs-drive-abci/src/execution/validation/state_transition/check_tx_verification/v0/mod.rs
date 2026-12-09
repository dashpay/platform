use crate::error::Error;
use dpp::block::block_info::BlockInfo;
use crate::execution::types::execution_event::ExecutionEvent;
use crate::execution::types::check_tx_reservation::CheckTxReservation;
use crate::execution::validation::state_transition::check_tx_verification::CheckTxExecutionEvent;
use crate::execution::validation::state_transition::transformer::StateTransitionSignerAwareActionTransformer;
use crate::execution::validation::state_transition::shield_from_asset_lock::StateTransitionShieldFromAssetLockTransitionActionTransformer;
use crate::execution::validation::state_transition::shield_from_identity::StateTransitionShieldFromIdentityTransitionActionTransformer;
use crate::platform_types::platform::PlatformRef;
use crate::execution::validation::state_transition::common::validate_identity_public_keys_limits::validate_identity_public_keys_limits;
use dpp::state_transition::identity_create_from_addresses_transition::accessors::IdentityCreateFromAddressesTransitionAccessorsV0;
use dpp::state_transition::identity_create_transition::accessors::IdentityCreateTransitionAccessorsV0;
use dpp::validation::SimpleConsensusValidationResult;
use crate::platform_types::check_tx_proof_verifier::CheckTxProofVerifier;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::rpc::core::CoreRPCLike;
use dpp::identity::state_transition::OptionallyAssetLockProved;
use dpp::prelude::ConsensusValidationResult;
use dpp::serialization::Signable;
use dpp::state_transition::signable_bytes_hasher::SignableBytesHasher;
use dpp::ProtocolError;
use dpp::state_transition::StateTransition;
use dpp::version::{DefaultForPlatformVersion, PlatformVersion};
use crate::error::execution::ExecutionError;
use crate::execution::check_tx::CheckTxLevel;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::batch::choose_first_reservation;
use crate::execution::validation::state_transition::batch::erase_refund_recipient_reservation;
use crate::execution::validation::state_transition::batch::reference_lookup_reservation;
use crate::execution::validation::state_transition::common::asset_lock::proof::verify_is_not_spent::AssetLockProofVerifyIsNotSpent;
use crate::execution::validation::state_transition::processor::address_witnesses::{StateTransitionAddressWitnessValidationV0, StateTransitionHasAddressWitnessValidationV0};
use crate::execution::validation::state_transition::processor::traits::shielded_proof::{
    StateTransitionHasShieldedProofValidationV0,
    StateTransitionShieldedMinimumFeeValidationV0, StateTransitionShieldedProofValidationV0,
};
use crate::execution::validation::state_transition::processor::addresses_minimum_balance::StateTransitionAddressesMinimumBalanceValidationV0;
use crate::execution::validation::state_transition::processor::advanced_structure_with_state::StateTransitionStructureKnownInStateValidationV0;
use crate::execution::validation::state_transition::processor::basic_structure::StateTransitionBasicStructureValidationV0;
use crate::execution::validation::state_transition::processor::emergency_switches::StateTransitionEmergencySwitchValidationV0;
use crate::execution::validation::state_transition::processor::identity_balance::StateTransitionIdentityBalanceValidationV0;
use crate::execution::validation::state_transition::processor::identity_based_signature::StateTransitionIdentityBasedSignatureValidationV0;
use crate::execution::validation::state_transition::processor::identity_nonces::{StateTransitionHasIdentityNonceValidationV0, StateTransitionIdentityNonceValidationV0};
use crate::execution::validation::state_transition::processor::is_allowed::StateTransitionIsAllowedValidationV0;
use crate::execution::validation::state_transition::processor::state::StateTransitionStateValidation;
use crate::execution::validation::state_transition::ValidationMode;
use crate::execution::validation::state_transition::processor::traits::address_balances_and_nonces::StateTransitionAddressBalancesAndNoncesValidation;
use crate::execution::validation::state_transition::batch::BatchTransitionCheckTxStateValidatingTransformer;
use crate::execution::validation::state_transition::identity_update::added_key_proofs_of_possession::v0::IdentityUpdateAddedKeyProofsOfPossessionValidationV0;
use crate::execution::validation::state_transition::common::validate_identity_public_key_ids_exist_in_state::validate_identity_public_key_ids_exist_in_state;
use dpp::state_transition::identity_update_transition::accessors::IdentityUpdateTransitionAccessorsV0;
use crate::execution::validation::state_transition::state_transitions::data_contract_common::check_tx_schema_patterns::validate_contract_schema_patterns_for_check_tx;
use drive::state_transition_action::batch::batched_transition::document_transition::DocumentTransitionAction;
use drive::state_transition_action::batch::batched_transition::BatchedTransitionAction;
use drive::state_transition_action::StateTransitionAction;
use std::collections::BTreeMap;
use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::identity::PartialIdentity;
use dpp::prelude::AddressNonce;

#[allow(clippy::too_many_arguments)]
fn transform_into_action_for_check_tx<C: CoreRPCLike>(
    state_transition: &StateTransition,
    platform: &PlatformRef<C>,
    remaining_address_balances: &Option<BTreeMap<PlatformAddress, (AddressNonce, Credits)>>,
    signer_identity: Option<&PartialIdentity>,
    validation_mode: ValidationMode,
    // Whether a batch is validated against the state as a block would, which the validation
    // mode of check tx leaves to the block (see `relies_on_gas_sponsor_to_pay`)
    validate_batch_against_state: bool,
    execution_context: &mut StateTransitionExecutionContext,
    proof_verifier: &CheckTxProofVerifier,
) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
    match state_transition {
        StateTransition::Batch(transition) if validate_batch_against_state => transition
            .transform_into_action_validating_against_state_for_check_tx(
                platform,
                platform.state.last_block_info(),
                signer_identity,
                validation_mode,
                execution_context,
                None,
            ),
        StateTransition::ShieldFromAssetLock(transition) => transition
            .transform_into_action_for_shield_from_asset_lock_transition(
                platform,
                state_transition.signable_bytes()?,
                validation_mode,
                platform.state.last_block_info(),
                execution_context,
                Some(proof_verifier),
                None,
            ),
        // Same shape as ShieldFromAssetLock: the proof is verified inside the transform so
        // block processing can turn a failure into a paid penalty; CheckTx passes its
        // admission budget and rejects on failure.
        StateTransition::ShieldFromIdentity(transition) => transition
            .transform_into_action_for_shield_from_identity_transition(
                platform,
                platform.state.last_block_info(),
                execution_context,
                Some(proof_verifier),
                None,
            ),
        _ => state_transition.transform_into_action_for_signer(
            platform,
            platform.state.last_block_info(),
            remaining_address_balances,
            signer_identity,
            validation_mode,
            execution_context,
            None,
        ),
    }
}

/// Changes the state transition to the execution event.
/// As this is for check tx it normally does not need to be versioned.
/// We keep the version here just in case for a future radical change.
pub(super) fn state_transition_to_execution_event_for_check_tx_v0<'a, C: CoreRPCLike>(
    platform: &'a PlatformRef<C>,
    state_transition: &StateTransition,
    check_tx_level: CheckTxLevel,
    proof_verifier: &CheckTxProofVerifier,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<Option<CheckTxExecutionEvent<'a>>>, Error> {
    // we need to validate the structure, the fees, and the signature
    let mut state_transition_execution_context =
        StateTransitionExecutionContext::default_for_platform_version(platform_version)?;

    // TODO: There is no point to have it here. There is "_" arm implemented.
    #[allow(unreachable_patterns)]
    match check_tx_level {
        CheckTxLevel::FirstTimeCheck => {
            if state_transition.has_is_allowed_validation()? {
                let result = state_transition.validate_is_allowed(platform_version)?;

                if !result.is_valid() {
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }
            }

            if state_transition.has_address_witness_validation(platform_version)? {
                let result = state_transition.validate_address_witnesses(
                    platform.drive,
                    None,
                    &mut state_transition_execution_context,
                    platform_version,
                )?;
                if !result.is_valid() {
                    // If the witnesses are not valid
                    // Proposers should remove such transactions from the block
                    // Other validators should reject blocks with such transactions
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }
            }

            // Start by validating addresses if the transition has input addresses
            let remaining_address_balances =
                if state_transition.has_addresses_balances_and_nonces_validation() {
                    // Here we validate that all input addresses have enough balance
                    // We also validate that nonces are bumped
                    let result = state_transition.validate_address_balances_and_nonces(
                        platform.drive,
                        &mut state_transition_execution_context,
                        None,
                        platform_version,
                    )?;
                    if !result.is_valid() {
                        // The nonces are not valid or there is not enough balance. The transaction is each replaying an input or there
                        // isn't enough balance, either way the transaction should be rejected.
                        return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                    }
                    Some(result.into_data()?)
                } else {
                    None
                };

            // Only identity top up and identity create do not have nonces validation
            if state_transition.has_identity_nonce_validation(platform_version)? {
                let result = state_transition.validate_identity_nonces(
                    &platform.into(),
                    platform.state.last_block_info(),
                    None,
                    &mut state_transition_execution_context,
                    platform_version,
                )?;

                if !result.is_valid() {
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }
            }

            // Only Data contract update does not have basic structure validation
            if state_transition.has_basic_structure_validation(platform_version) {
                // First we validate the basic structure
                let result = state_transition
                    .validate_basic_structure(platform.config.network, platform_version)?;

                if !result.is_valid() {
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }
            }

            let result = validate_identity_create_keys_not_yet_expired(
                state_transition,
                platform,
                platform_version,
            )?;
            if !result.is_valid() {
                return Ok(ConsensusValidationResult::new_with_errors(result.errors));
            }

            // Validate minimum fee for shielded spending transitions (stateless, uses public
            // value_balance). This is cheaper than proof verification so we check it first.
            // Only applies to ShieldedTransfer/Unshield/ShieldedWithdrawal — Shield pays from
            // address inputs and ShieldFromAssetLock pays from the asset lock.
            if state_transition.has_shielded_minimum_fee_validation() {
                let result = state_transition.validate_minimum_shielded_fee(platform_version)?;
                if !result.is_valid() {
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }
            }

            // Only identity create does not use identity in state validation, because it doesn't yet have the identity in state
            let mut maybe_identity = if state_transition.uses_identity_in_state() {
                // Validating signature for identity based state transitions (all those except identity create and identity top up)
                // As we already have removed identity create above, it just splits between identity top up (below - false) and
                // all other state transitions (above - true)
                let result = if state_transition.validates_signature_based_on_identity_info() {
                    state_transition.validate_identity_signed_state_transition(
                        platform.drive,
                        None,
                        &mut state_transition_execution_context,
                        platform_version,
                    )
                } else {
                    state_transition.retrieve_identity_info(
                        platform.drive,
                        None,
                        &mut state_transition_execution_context,
                        platform_version,
                    )
                }?;
                if !result.is_valid() {
                    // If the signature is not valid or if we could not retrieve identity info
                    // we do not have the user pay for the state transition.
                    // Since it is most likely not from them
                    // Proposers should remove such transactions from the block
                    // Other validators should reject blocks with such transactions
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }
                Some(result.into_data()?)
            } else {
                None
            };

            // An emergency switch that is paused or off refuses what it gates, as a block
            // does, at the time of the last committed block. Not active before protocol
            // version 16.
            //
            // Check tx has no block of its own, so it reads the last committed block's time
            // and the statuses that block left. It is therefore one block behind in both
            // directions: a vote that reaches a share is acted on here once the next block has
            // counted it, and a pause that ended is lifted here once a block at or past its
            // end is committed. A transition refused in that last stretch is accepted when
            // sent again; one admitted too early is refused by the block without a fee.
            let result = state_transition.validate_emergency_switches(
                maybe_identity.as_ref(),
                platform.state,
                platform.state.last_block_info().time_ms,
                platform_version,
            )?;
            if !result.is_valid() {
                return Ok(ConsensusValidationResult::new_with_errors(result.errors));
            }

            // A contract create or update is held to the mempool's pattern bound before the
            // balance pre-check estimates its registration fee: before protocol version 15 the
            // estimate parses every index, compiling each `regexPattern` of a contested index,
            // and nothing has bounded how many there are or how large they compile. After the
            // signature, so only the holder of an identity's key has a contract's patterns
            // read. Mempool policy, as the bound describes; block execution never runs this
            // function.
            let result =
                validate_contract_schema_patterns_for_check_tx(state_transition, platform_version)?;
            if !result.is_valid() {
                return Ok(ConsensusValidationResult::new_with_errors(result.errors));
            }

            // For identity credit withdrawal and identity credit transfers we have a balance pre check that includes a
            // processing amount and the transfer amount.
            // For other state transitions we only check a min balance for an amount set per version.
            // This is not done for identity create and identity top up who don't have this check here
            if state_transition.has_identity_minimum_balance_pre_check_validation() {
                // Validating that we have sufficient balance for a transfer or withdrawal,
                // this must happen after validating the signature
                let identity =
                    maybe_identity
                        .as_mut()
                        .ok_or(ProtocolError::CorruptedCodeExecution(
                            "identity must be known to validate the balance".to_string(),
                        ))?;

                let result = state_transition
                    .validate_identity_minimum_balance_pre_check(identity, platform_version)?;

                if !result.is_valid() {
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }
            }

            // An identity update's signature does not cover the proofs of possession of the keys
            // it adds, and from protocol version 15 a block refuses without a fee an update whose
            // proof does not verify. The proofs are verified here, after the identity signature, so
            // such an update does not enter the mempool, and their verification counts in the fee
            // estimate as it does in a block. Only the proofs: an update queued behind another of
            // the same identity carries a revision the state does not hold yet, so the revision is
            // left to the block. Admission is not consensus, so every protocol version gets this.
            // They are verified by generation 0, the generation identity update advanced structure
            // validation 1 uses, so admission refuses the same proofs such a block refuses.
            // The proofs are signatures, verified as identity create verifies the same proofs,
            // without the check_tx proof capacity: that capacity bounds shielded proof verification,
            // and an update that had to take it would be answered busy whenever shielded proofs
            // hold it, while updates with a failing proof, which no fee pays for, would keep it
            // from shielded transitions.
            if let StateTransition::IdentityUpdate(identity_update) = state_transition {
                let result = identity_update.validate_added_key_proofs_of_possession_v0(
                    &state_transition.signable_bytes()?,
                    &mut state_transition_execution_context,
                );

                if !result.is_valid() {
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }

                // The fee estimate below reads the stored keys an update disables, and Drive
                // fails with an internal error on a key id the identity does not have. A block
                // refuses such an update in state validation, which check tx does not run, so
                // the same check runs here first and the client gets
                // `MissingIdentityPublicKeyIdsError` instead. Identity keys are never removed,
                // so a recheck cannot find a key missing that this check found. Admission is
                // not consensus, so every protocol version gets this.
                let key_ids_to_disable = identity_update.public_key_ids_to_disable();
                if !key_ids_to_disable.is_empty() {
                    let result = validate_identity_public_key_ids_exist_in_state(
                        identity_update.identity_id(),
                        key_ids_to_disable,
                        platform.drive,
                        &mut state_transition_execution_context,
                        None,
                        platform_version,
                    )?;

                    if !result.is_valid() {
                        return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                    }
                }
            }

            // A signer who got through the pre-check on a request for gas sponsorship alone
            // could not pay for a failed batch, and a failed batch is never sponsored. Such a
            // batch is validated like a block would, state included, so that what a proposer
            // would execute for free never reaches the mempool. The validation mode stays
            // `CheckTx`: it names where validation runs, not how deep it goes.
            let relies_on_gas_sponsor_to_pay = match maybe_identity.as_ref() {
                Some(identity) => {
                    state_transition.relies_on_gas_sponsor_to_pay(identity, platform_version)?
                }
                None => false,
            };

            // For address-based state transitions that transfer or withdraw, we have a balance pre-check
            // that validates addresses have enough remaining balance after the input amounts to cover fees.
            if state_transition.has_addresses_minimum_balance_pre_check_validation() {
                // Validating that addresses have sufficient remaining balance for fees,
                // this must happen after validating the address balances and nonces

                let address_balances = remaining_address_balances.as_ref().ok_or(
                    ProtocolError::CorruptedCodeExecution(
                        "address balances must be known to validate the minimum balance"
                            .to_string(),
                    ),
                )?;
                let result = state_transition.validate_addresses_minimum_balance_pre_check(
                    address_balances,
                    platform_version,
                )?;

                if !result.is_valid() {
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }
            }

            let action = if state_transition
                .requires_advanced_structure_validation_with_state_on_check_tx()
            {
                let state_transition_action_result = transform_into_action_for_check_tx(
                    state_transition,
                    platform,
                    &remaining_address_balances,
                    maybe_identity.as_ref(),
                    ValidationMode::CheckTx,
                    relies_on_gas_sponsor_to_pay,
                    &mut state_transition_execution_context,
                    proof_verifier,
                )?;
                if !state_transition_action_result.is_valid_with_data() {
                    return Ok(ConsensusValidationResult::new_with_errors(
                        state_transition_action_result.errors,
                    ));
                }
                let action = state_transition_action_result.into_data()?;

                // Validating structure
                let result = state_transition.validate_advanced_structure_from_state(
                    platform.state.last_block_info(),
                    platform.config.network,
                    &action,
                    maybe_identity.as_ref(),
                    &mut state_transition_execution_context,
                    platform_version,
                )?;

                if !result.is_valid() {
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }
                Some(action)
            } else {
                None
            };

            // The batch, now built, names who pays. A signer who relied on a sponsor the
            // document types do not offer, or who is their own contract's owner, pays
            // themselves, and is held to the floor the pre-check holds an unsponsored batch to
            // before any of its state is validated
            if let (true, Some(identity), Some(action)) = (
                relies_on_gas_sponsor_to_pay,
                maybe_identity.as_ref(),
                action.as_ref(),
            ) {
                let result = state_transition
                    .validate_identity_minimum_balance_once_gas_payer_is_known(
                        identity,
                        action,
                        platform_version,
                    )?;
                if !result.is_valid() {
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }
            }

            let validates_state =
                state_transition.validates_full_state_on_check_tx() || relies_on_gas_sponsor_to_pay;
            let action = if validates_state {
                // A sponsored batch joins the next block, so its state is judged at that
                // block's height: an age counted in blocks (a `refersTo`'s
                // `minimumAgeBlocks`) is then the one the block sees
                let last_block_info = platform.state.last_block_info();
                let next_block_info = BlockInfo {
                    height: last_block_info.height.saturating_add(1),
                    ..*last_block_info
                };
                let block_info = if relies_on_gas_sponsor_to_pay {
                    &next_block_info
                } else {
                    last_block_info
                };
                // Validating structure
                let result = state_transition.validate_state(
                    action,
                    platform,
                    ValidationMode::CheckTx,
                    block_info,
                    &mut state_transition_execution_context,
                    None,
                )?;

                if !result.is_valid() {
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }
                result.data
            } else if matches!(state_transition, StateTransition::IdentityCreate(_)) {
                // An identity create keeps the action built for its advanced structure
                // validation, so its asset lock proof and signature are verified once. Every
                // other transition is transformed again below: keeping its action would change
                // its check_tx fee estimate, which counts the operations of both transforms (a
                // batch's transform adds the fees of the contracts and tokens it reads). Block
                // execution never runs this function, so this decides mempool admission only
                // and is inert for consensus at every protocol version.
                action
            } else {
                None
            };

            let action = if let Some(action) = action {
                action
            } else {
                let state_transition_action_result = transform_into_action_for_check_tx(
                    state_transition,
                    platform,
                    &remaining_address_balances,
                    maybe_identity.as_ref(),
                    ValidationMode::CheckTx,
                    relies_on_gas_sponsor_to_pay,
                    &mut state_transition_execution_context,
                    proof_verifier,
                )?;
                if !state_transition_action_result.is_valid_with_data() {
                    return Ok(ConsensusValidationResult::new_with_errors(
                        state_transition_action_result.errors,
                    ));
                }
                state_transition_action_result.into_data()?
            };

            // ShieldFromIdentity is deferred until the caller has performed
            // authoritative execution-event fee admission. Other shielded
            // transitions retain their existing proof-validation order.
            if state_transition.has_shielded_proof_validation()
                && state_transition
                    .shielded_proof_identity_nonce_admission_key()
                    .is_none()
            {
                let _permit = proof_verifier
                    .try_acquire(state_transition.shielded_proof_action_count())
                    .ok_or(Error::Execution(
                        ExecutionError::CheckTxProofVerificationBusy,
                    ))?;
                let result = state_transition.validate_shielded_proof(platform_version)?;
                if !result.is_valid() {
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }
            }

            // Work a block bills for state check tx did not validate is reserved on top of the
            // estimate: an erase's refund work is inert before protocol version 15, where basic
            // structure validation above refuses the erase kind
            let reservation = if validates_state {
                CheckTxReservation::default()
            } else {
                reserve_unvalidated_state_work(&action, platform, platform_version)?
            };
            let reserved_bounds = reservation.bounds.clone();
            state_transition_execution_context.add_operations(reservation.into_operations());

            let event = ExecutionEvent::create_from_state_transition_action(
                action,
                maybe_identity,
                platform.state.last_committed_block_epoch_ref(),
                state_transition_execution_context,
                platform_version,
            )?;

            Ok(ConsensusValidationResult::new_with_data(Some(
                CheckTxExecutionEvent {
                    event,
                    reserved_bounds,
                },
            )))
        }
        CheckTxLevel::Recheck => {
            // A transition admitted before an emergency switch was flipped leaves the mempool
            // once the switch gates it. A recheck verifies no signature and loads no signing
            // key, so while the switch of a key type refuses the signing key is read for it:
            // without that, a transition signed with a key of a gated type would stay in every
            // mempool until a proposer tried it.
            let last_block_time_ms = platform.state.last_block_info().time_ms;
            let signing_identity = state_transition.emergency_switch_signing_identity_for_recheck(
                platform.drive,
                platform.state,
                last_block_time_ms,
                platform_version,
            )?;
            let result = state_transition.validate_emergency_switches(
                signing_identity.as_ref(),
                platform.state,
                last_block_time_ms,
                platform_version,
            )?;
            if !result.is_valid() {
                return Ok(ConsensusValidationResult::new_with_errors(result.errors));
            }

            let result = validate_identity_create_keys_not_yet_expired(
                state_transition,
                platform,
                platform_version,
            )?;
            if !result.is_valid() {
                return Ok(ConsensusValidationResult::new_with_errors(result.errors));
            }

            if let Some(asset_lock_proof) = state_transition.optional_asset_lock_proof() {
                let mut signable_bytes_hasher =
                    SignableBytesHasher::Bytes(state_transition.signable_bytes()?);
                // we should check that the asset lock is still valid
                let validation_result = asset_lock_proof
                    .verify_is_not_spent_and_has_enough_balance(
                        platform,
                        &mut signable_bytes_hasher,
                        state_transition
                            .required_asset_lock_balance_for_processing_start(platform_version)?,
                        None,
                        platform_version,
                    )?;

                if validation_result.is_valid() {
                    Ok(ConsensusValidationResult::new_with_data(None))
                } else {
                    Ok(ConsensusValidationResult::new_with_errors(
                        validation_result.errors,
                    ))
                }
            } else {
                // Start by validating addresses if the transition has input addresses
                let remaining_address_balances =
                    if state_transition.has_addresses_balances_and_nonces_validation() {
                        // Here we validate that all input addresses have enough balance
                        // We also validate that nonces are bumped
                        let result = state_transition.validate_address_balances_and_nonces(
                            platform.drive,
                            &mut state_transition_execution_context,
                            None,
                            platform_version,
                        )?;
                        if !result.is_valid() {
                            // The nonces are not valid or there is not enough balance. The transaction is each replaying an input or there
                            // isn't enough balance, either way the transaction should be rejected.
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
                        None,
                        &mut state_transition_execution_context,
                        platform_version,
                    )?;

                    if !result.is_valid() {
                        return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                    }
                }

                let maybe_identity = if state_transition.uses_identity_in_state() {
                    if let Some(owner_id) = state_transition.owner_id() {
                        platform.drive.fetch_identity_with_balance(
                            owner_id.to_buffer(),
                            None,
                            platform_version,
                        )?
                    } else {
                        None
                    }
                } else {
                    None
                };

                // What the first time check decided for a signer who relies on a gas sponsor
                // holds on every recheck: the tokens or the state the batch depends on may have
                // been spent since it was admitted, and nobody could be charged for its failure,
                // so its state is validated in full again.
                let relies_on_gas_sponsor_to_pay = match maybe_identity.as_ref() {
                    Some(identity) => {
                        state_transition.relies_on_gas_sponsor_to_pay(identity, platform_version)?
                    }
                    None => false,
                };

                // As on the first check, before the non-validating parse compiles the patterns
                let result = validate_contract_schema_patterns_for_check_tx(
                    state_transition,
                    platform_version,
                )?;
                if !result.is_valid() {
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }

                let state_transition_action_result = transform_into_action_for_check_tx(
                    state_transition,
                    platform,
                    &remaining_address_balances,
                    // A recheck does not run advanced structure validation, the only consumer
                    // of what the transformer resolves for the signer, and loads no signer keys.
                    None,
                    ValidationMode::RecheckTx,
                    relies_on_gas_sponsor_to_pay,
                    &mut state_transition_execution_context,
                    proof_verifier,
                )?;

                if !state_transition_action_result.is_valid_with_data() {
                    return Ok(ConsensusValidationResult::new_with_errors(
                        state_transition_action_result.errors,
                    ));
                }
                let action = state_transition_action_result.into_data()?;

                // As on the first check: a batch naming no sponsor is the signer's to pay
                if let (true, Some(identity)) =
                    (relies_on_gas_sponsor_to_pay, maybe_identity.as_ref())
                {
                    let result = state_transition
                        .validate_identity_minimum_balance_once_gas_payer_is_known(
                            identity,
                            &action,
                            platform_version,
                        )?;
                    if !result.is_valid() {
                        return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                    }
                }

                let action = if relies_on_gas_sponsor_to_pay {
                    let result = state_transition.validate_state(
                        Some(action),
                        platform,
                        ValidationMode::RecheckTx,
                        platform.state.last_block_info(),
                        &mut state_transition_execution_context,
                        None,
                    )?;

                    if !result.is_valid() {
                        return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                    }
                    result.into_data()?
                } else {
                    action
                };

                // Advanced structure validation judged the action fee agreements of a batch on
                // the first check only. The amounts its contracts declare and the epoch's fee
                // multiplier can move while it waits, and a block would refuse it; the
                // transformer read both again, so the agreements are judged again off the
                // action, and a batch that no longer covers them leaves the mempool.
                if let StateTransitionAction::BatchAction(batch_action) = &action {
                    if let Err(error) = batch_action.validate_action_fee_agreements()? {
                        return Ok(ConsensusValidationResult::new_with_errors(vec![error]));
                    }
                }

                // As on the first check, for a batch whose state was not validated
                let reservation = if relies_on_gas_sponsor_to_pay {
                    CheckTxReservation::default()
                } else {
                    reserve_unvalidated_state_work(&action, platform, platform_version)?
                };
                let reserved_bounds = reservation.bounds.clone();
                state_transition_execution_context.add_operations(reservation.into_operations());

                let event = ExecutionEvent::create_from_state_transition_action(
                    action,
                    maybe_identity,
                    platform.state.last_committed_block_epoch_ref(),
                    state_transition_execution_context,
                    platform_version,
                )?;

                Ok(ConsensusValidationResult::new_with_data(Some(
                    CheckTxExecutionEvent {
                        event,
                        reserved_bounds,
                    },
                )))
            }
        }
        _ => Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
            "CheckTxLevel must be first time check or recheck",
        ))),
    }
}

/// The operations check tx reserves, on top of the estimated fee of `action`, for the work a
/// block bills where check tx did not validate the state: what the `chooseFirst` checks of its
/// creates may bill (`choose_first_reservation`: their hashes and the competitor scan's budget),
/// the work the refunds of each of its erases cause for other identities
/// (`erase_refund_recipient_reservation`, priced at the epoch check tx estimates in), and the
/// `refersTo` lookups of its creates (`reference_lookup_reservation`: the computed keys' hashes,
/// an allowance for each lookup query and the delete of each document a lookup consumes, priced
/// in the block check tx estimates in). Fee validation holds the payer to all of them; the gas
/// check tx reports leaves out the bounds (see `CheckTxReservation`).
///
/// Mempool admission only, at every protocol version: a block validates the state and bills
/// what it reads. No erase exists before protocol version 15 and no lookup before 14, so their
/// reservations add nothing there.
fn reserve_unvalidated_state_work<C>(
    action: &StateTransitionAction,
    platform: &PlatformRef<C>,
    platform_version: &PlatformVersion,
) -> Result<CheckTxReservation, Error> {
    let mut reserved = choose_first_reservation(action, platform_version)?;
    if let StateTransitionAction::BatchAction(batch) = action {
        for transition in batch.transitions() {
            if let BatchedTransitionAction::DocumentAction(DocumentTransitionAction::EraseAction(
                _,
            )) = transition
            {
                reserved.billed.push(erase_refund_recipient_reservation(
                    platform.drive,
                    platform.state.last_committed_block_epoch_ref(),
                    platform_version,
                )?);
            }
        }
    }
    reserved.extend(reference_lookup_reservation(
        action,
        platform.drive,
        platform.state.last_block_info(),
        platform_version,
    )?);
    Ok(reserved)
}

/// Refuses an identity create carrying a key already expired at the last block's time.
/// A block refuses it too, but charges the asset lock or the inputs for it
/// (`validate_identity_public_keys_limits` in the create's state validation, which check tx does
/// not run for it). The shielded pool's identity create is left out: its proof validation
/// refuses any key with an expiry. Block execution never runs this function, so this decides
/// mempool admission only and is inert for consensus at every protocol version.
fn validate_identity_create_keys_not_yet_expired<C>(
    state_transition: &StateTransition,
    platform: &PlatformRef<C>,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    let keys = match state_transition {
        StateTransition::IdentityCreate(transition) => transition.public_keys(),
        StateTransition::IdentityCreateFromAddresses(transition) => transition.public_keys(),
        _ => return Ok(SimpleConsensusValidationResult::new()),
    };
    // No key can carry an expiry before the limits are validated.
    if platform_version
        .drive_abci
        .validation_and_processing
        .state_transitions
        .common_validation_methods
        .validate_identity_public_keys_limits
        .is_none()
    {
        return Ok(SimpleConsensusValidationResult::new());
    }
    validate_identity_public_keys_limits(keys, platform.state.last_block_info(), platform_version)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::check_tx::CheckTxLevel;
    use crate::execution::validation::state_transition::state_transitions::test_helpers::{
        create_dummy_serialized_action, insert_anchor_into_state, set_pool_total_balance,
        setup_platform,
    };
    use crate::execution::validation::state_transition::state_transitions::tests::setup_identity;
    use crate::platform_types::platform::PlatformRef;
    use crate::platform_types::platform_state::PlatformStateV0Methods;
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::setup::TestPlatformBuilder;
    use dpp::block::block_info::BlockInfo;
    use dpp::consensus::state::state_error::StateError;
    use dpp::consensus::ConsensusError;
    use dpp::dash_to_credits;
    use dpp::data_contract::accessors::v0::DataContractV0Setters;
    use dpp::data_contract::config::DataContractConfig;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::serialization::PlatformSerializable;
    use dpp::state_transition::data_contract_create_transition::methods::DataContractCreateTransitionMethodsV0;
    use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
    use dpp::state_transition::shielded_transfer_transition::v0::ShieldedTransferTransitionV0;
    use dpp::state_transition::shielded_transfer_transition::ShieldedTransferTransition;
    use dpp::tests::json_document::json_document_to_contract_with_ids;
    use dpp::version::DefaultForPlatformVersion;
    use platform_version::version::PlatformVersion;

    /// Helper to build a signed DataContractCreate StateTransition and return it alongside
    /// the platform instance. This keeps individual tests concise.
    async fn setup_data_contract_create_transition(
        credits: dpp::fee::Credits,
    ) -> (
        crate::test::helpers::setup::TempPlatform<MockCoreRPCLike>,
        StateTransition,
    ) {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();

        let (identity, signer, key) = setup_identity(&mut platform, 958, credits);

        let mut data_contract = json_document_to_contract_with_ids(
            "tests/supporting_files/contract/dpns/dpns-contract-contested-unique-index.json",
            None,
            None,
            false,
            platform_version,
        )
        .expect("expected to get contract");

        // Upgrade config to V1 (required since protocol version 12)
        data_contract
            .set_config(DataContractConfig::default_for_version(platform_version).unwrap());

        let data_contract_create_transition = DataContractCreateTransition::new_from_data_contract(
            data_contract,
            1,
            &identity.into_partial_identity_info(),
            key.id(),
            &signer,
            platform_version,
            None,
        )
        .await
        .expect("expected to create transition");

        let state_transition: StateTransition = data_contract_create_transition.into();

        (platform, state_transition)
    }

    mod first_time_check {
        use super::*;

        fn shielded_transfer_with_dummy_proof(anchor: [u8; 32]) -> StateTransition {
            let fee = dpp::shielded::compute_minimum_shielded_fee(1, PlatformVersion::latest())
                .expect("minimum shielded fee");

            StateTransition::ShieldedTransfer(ShieldedTransferTransition::V0(
                ShieldedTransferTransitionV0 {
                    actions: vec![create_dummy_serialized_action()],
                    value_balance: fee,
                    anchor,
                    proof: vec![0; 100],
                    binding_signature: [0; 64],
                },
            ))
        }

        #[test]
        fn shielded_state_admission_precedes_proof_capacity() {
            let platform_version = PlatformVersion::latest();
            let platform = setup_platform();
            set_pool_total_balance(&platform, 1_000_000_000);

            let verifier = CheckTxProofVerifier::new(1);
            let _held_permit = verifier.try_acquire(1).expect("held test permit");

            let platform_state = platform.state.load();
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &platform_state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            let missing_anchor = [42; 32];
            let result = state_transition_to_execution_event_for_check_tx_v0(
                &platform_ref,
                &shielded_transfer_with_dummy_proof(missing_anchor),
                CheckTxLevel::FirstTimeCheck,
                &verifier,
                platform_version,
            )
            .expect("state rejection must occur before proof admission");

            assert!(result.errors.iter().any(|error| matches!(
                error,
                ConsensusError::StateError(StateError::InvalidAnchorError(_))
            )));

            insert_anchor_into_state(&platform, &missing_anchor);
            let error = match state_transition_to_execution_event_for_check_tx_v0(
                &platform_ref,
                &shielded_transfer_with_dummy_proof(missing_anchor),
                CheckTxLevel::FirstTimeCheck,
                &verifier,
                platform_version,
            ) {
                Err(error) => error,
                Ok(_) => panic!("admissible proof work must fail fast when capacity is occupied"),
            };

            assert!(matches!(
                error,
                Error::Execution(ExecutionError::CheckTxProofVerificationBusy)
            ));
        }

        #[tokio::test]
        async fn should_return_valid_result_for_data_contract_create() {
            let platform_version = PlatformVersion::latest();
            let (platform, state_transition) =
                setup_data_contract_create_transition(dash_to_credits!(2.0)).await;

            let platform_state = platform.state.load();
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &platform_state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            let result = state_transition_to_execution_event_for_check_tx_v0(
                &platform_ref,
                &state_transition,
                CheckTxLevel::FirstTimeCheck,
                &platform.check_tx_proof_verifier,
                platform_version,
            );

            assert!(result.is_ok(), "should not return an error");
            let validation_result = result.unwrap();
            assert!(
                validation_result.is_valid(),
                "validation should succeed: {:?}",
                validation_result.errors
            );
            // For FirstTimeCheck, the execution event should be Some(Some(...))
            assert!(validation_result.data.is_some());
            assert!(validation_result.data.unwrap().is_some());
        }

        #[tokio::test]
        async fn should_return_invalid_result_for_insufficient_balance() {
            let platform_version = PlatformVersion::latest();
            // Give the identity very little balance -- not enough for the data contract create.
            // The minimum balance pre-check should reject this.
            let (platform, state_transition) = setup_data_contract_create_transition(1).await;

            let platform_state = platform.state.load();
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &platform_state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            let result = state_transition_to_execution_event_for_check_tx_v0(
                &platform_ref,
                &state_transition,
                CheckTxLevel::FirstTimeCheck,
                &platform.check_tx_proof_verifier,
                platform_version,
            );

            assert!(
                result.is_ok(),
                "should not return an Error, just an invalid validation result"
            );
            let validation_result = result.unwrap();
            assert!(
                !validation_result.is_valid(),
                "validation should fail for insufficient balance"
            );
        }

        #[tokio::test]
        async fn should_return_invalid_result_for_bad_signature() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(2.0));

            let mut data_contract = json_document_to_contract_with_ids(
                "tests/supporting_files/contract/dpns/dpns-contract-contested-unique-index.json",
                None,
                None,
                false,
                platform_version,
            )
            .expect("expected to get contract");

            // Upgrade config to V1 (required since protocol version 12)
            data_contract
                .set_config(DataContractConfig::default_for_version(platform_version).unwrap());

            let data_contract_create_transition =
                DataContractCreateTransition::new_from_data_contract(
                    data_contract,
                    1,
                    &identity.into_partial_identity_info(),
                    key.id(),
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expected to create transition");

            let mut state_transition: StateTransition = data_contract_create_transition.into();

            // Corrupt the signature to make it invalid
            state_transition.set_signature(dpp::platform_value::BinaryData::new(vec![0u8; 65]));

            let platform_state = platform.state.load();
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &platform_state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            let result = state_transition_to_execution_event_for_check_tx_v0(
                &platform_ref,
                &state_transition,
                CheckTxLevel::FirstTimeCheck,
                &platform.check_tx_proof_verifier,
                platform_version,
            );

            assert!(result.is_ok(), "should not return an Error");
            let validation_result = result.unwrap();
            assert!(
                !validation_result.is_valid(),
                "validation should fail for bad signature"
            );
        }

        /// A transition whose owner identity does not exist in state must fail
        /// with an IdentityNotFoundError surfaced via the identity-signed
        /// validation branch (not an Err).
        #[tokio::test]
        async fn should_return_invalid_when_owner_identity_not_in_state() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            // Build a transition, then drop the identity from the setup by
            // using setup_identity_without_adding_it so the signer exists but
            // the state does not contain the identity.
            use crate::execution::validation::state_transition::state_transitions::tests::setup_identity_without_adding_it;
            let (identity, signer, key) =
                setup_identity_without_adding_it(333, dash_to_credits!(2.0));

            let mut data_contract = json_document_to_contract_with_ids(
                "tests/supporting_files/contract/dpns/dpns-contract-contested-unique-index.json",
                None,
                None,
                false,
                platform_version,
            )
            .expect("expected to get contract");

            data_contract
                .set_config(DataContractConfig::default_for_version(platform_version).unwrap());

            let data_contract_create_transition =
                DataContractCreateTransition::new_from_data_contract(
                    data_contract,
                    1,
                    &identity.into_partial_identity_info(),
                    key.id(),
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expected to create transition");

            let state_transition: StateTransition = data_contract_create_transition.into();

            let platform_state = platform.state.load();
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &platform_state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            let result = state_transition_to_execution_event_for_check_tx_v0(
                &platform_ref,
                &state_transition,
                CheckTxLevel::FirstTimeCheck,
                &platform.check_tx_proof_verifier,
                platform_version,
            );

            assert!(result.is_ok(), "should not return an Err");
            let validation_result = result.unwrap();
            assert!(
                !validation_result.is_valid(),
                "validation should fail: identity missing"
            );
            use dpp::consensus::signature::SignatureError;
            assert!(
                validation_result.errors.iter().any(|e| matches!(
                    e,
                    ConsensusError::SignatureError(SignatureError::IdentityNotFoundError(_))
                )),
                "expected IdentityNotFoundError, got: {:?}",
                validation_result.errors
            );
            // Silence unused: platform is mutable only to match existing setup function style.
            let _ = &mut platform;
        }

        #[tokio::test]
        async fn should_return_invalid_result_for_replayed_nonce() {
            let platform_version = PlatformVersion::latest();
            let (platform, state_transition) =
                setup_data_contract_create_transition(dash_to_credits!(2.0)).await;

            let serialized = state_transition
                .serialize_to_bytes()
                .expect("expected to serialize");

            let platform_state = platform.state.load();

            // First, process the transition to consume the nonce
            let transaction = platform.drive.grove.start_transaction();
            platform
                .platform
                .process_raw_state_transitions(
                    std::slice::from_ref(&serialized),
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            // Now try the same transition again -- the nonce should be invalid
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &platform_state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            let result = state_transition_to_execution_event_for_check_tx_v0(
                &platform_ref,
                &state_transition,
                CheckTxLevel::FirstTimeCheck,
                &platform.check_tx_proof_verifier,
                platform_version,
            );

            assert!(result.is_ok(), "should not return an Error");
            let validation_result = result.unwrap();
            assert!(
                !validation_result.is_valid(),
                "should fail because the nonce has already been used"
            );
            assert!(
                validation_result.errors.iter().any(|e| matches!(
                    e,
                    ConsensusError::StateError(StateError::InvalidIdentityNonceError(_))
                )),
                "expected InvalidIdentityNonceError but got: {:?}",
                validation_result.errors
            );
        }
    }

    mod recheck {
        use super::*;

        #[tokio::test]
        async fn should_return_valid_result_for_data_contract_create_recheck() {
            let platform_version = PlatformVersion::latest();
            let (platform, state_transition) =
                setup_data_contract_create_transition(dash_to_credits!(2.0)).await;

            let platform_state = platform.state.load();
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &platform_state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            // Recheck for a DataContractCreate: no asset lock proof, has identity nonce,
            // goes through the non-asset-lock recheck path
            let result = state_transition_to_execution_event_for_check_tx_v0(
                &platform_ref,
                &state_transition,
                CheckTxLevel::Recheck,
                &platform.check_tx_proof_verifier,
                platform_version,
            );

            assert!(result.is_ok(), "should not return an error");
            let validation_result = result.unwrap();
            assert!(
                validation_result.is_valid(),
                "recheck should pass for valid transition: {:?}",
                validation_result.errors
            );
            assert!(
                validation_result.data.is_some(),
                "should return an execution event for recheck"
            );
        }

        #[tokio::test]
        async fn should_return_invalid_result_for_replayed_nonce_on_recheck() {
            let platform_version = PlatformVersion::latest();
            let (platform, state_transition) =
                setup_data_contract_create_transition(dash_to_credits!(2.0)).await;

            let serialized = state_transition
                .serialize_to_bytes()
                .expect("expected to serialize");

            let platform_state = platform.state.load();

            // Process the transition first to consume the nonce
            let transaction = platform.drive.grove.start_transaction();
            platform
                .platform
                .process_raw_state_transitions(
                    std::slice::from_ref(&serialized),
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process state transition");

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            // Recheck should fail because the nonce is spent
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &platform_state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            let result = state_transition_to_execution_event_for_check_tx_v0(
                &platform_ref,
                &state_transition,
                CheckTxLevel::Recheck,
                &platform.check_tx_proof_verifier,
                platform_version,
            );

            assert!(result.is_ok(), "should not return an Error");
            let validation_result = result.unwrap();
            assert!(
                !validation_result.is_valid(),
                "recheck should fail because nonce was consumed"
            );
            assert!(
                validation_result.errors.iter().any(|e| matches!(
                    e,
                    ConsensusError::StateError(StateError::InvalidIdentityNonceError(_))
                )),
                "expected InvalidIdentityNonceError but got: {:?}",
                validation_result.errors
            );
        }
    }
}
