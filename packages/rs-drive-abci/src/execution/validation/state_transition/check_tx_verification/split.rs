use super::v0::{
    next_block_info, recheck_asset_lock, reserve_unvalidated_state_work,
    validate_added_keys_contract_bounds_for_check_tx,
    validate_public_key_hashes_not_in_state_for_check_tx,
    validate_token_pool_state_left_to_the_block,
};
use super::CheckTxExecutionEvent;
use crate::error::{execution::ExecutionError, Error};
use crate::execution::check_tx::CheckTxLevel;
use crate::execution::types::check_tx_reservation::CheckTxReservation;
use crate::execution::types::execution_event::ExecutionEvent;
use crate::execution::validation::state_transition::address_funding_from_asset_lock::StateTransitionStructureKnownInStateValidationForAddressFundingFromAssetLockTransition;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::common::asset_lock::proof::verify_is_not_spent::AssetLockProofVerifyIsNotSpent;
use crate::execution::validation::state_transition::shielded_common::validate_nullifiers;
use crate::execution::validation::state_transition::authorization::{
    AssetLockTransitionRef, ExecutionInput, StateTransitionAuthorization,
};
use crate::execution::validation::state_transition::batch::{
    predicate_reservation, prepare_batch_action, validate_batch_state,
    BatchTransitionCheckTxStateValidatingTransformer,
};
use crate::execution::validation::state_transition::common::validate_identity_public_key_ids_exist_in_state::validate_identity_public_key_ids_exist_in_state;
use crate::execution::validation::state_transition::common::validate_identity_public_keys_limits::validate_identity_public_keys_not_expired;
use crate::execution::validation::state_transition::processor::advanced_structure_with_state::StateTransitionStructureKnownInStateValidationV0;
use crate::execution::validation::state_transition::processor::advanced_structure_without_state::StateTransitionAdvancedStructureValidationV0;
use crate::execution::validation::state_transition::processor::identity_balance::StateTransitionIdentityBalanceValidationV0;
use crate::execution::validation::state_transition::processor::state::StateTransitionStateValidation;
use crate::execution::validation::state_transition::processor::traits::shielded_proof::{
    validate_shielded_proof, ShieldedProofToCheck, StateTransitionHasShieldedProofValidationV0,
};
use crate::execution::validation::state_transition::processor::v1::{
    transform_into_action, validate_advanced_structure, validate_advanced_structure_from_state,
    validate_before_proofs, PreExecution,
};
use crate::execution::validation::state_transition::state_transitions::data_contract_common::check_tx_schema_patterns::validate_contract_schema_patterns_for_check_tx;
use crate::execution::validation::state_transition::ValidationMode;
use crate::platform_types::platform::PlatformRef;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::rpc::core::CoreRPCLike;
use dpp::asset_lock::reduced_asset_lock_value::AssetLockValueGettersV0;
use dpp::dashcore::ScriptBuf;
use dpp::identity::state_transition::OptionallyAssetLockProved;
use dpp::prelude::{AssetLockProof, ConsensusValidationResult};
use dpp::state_transition::address_funding_from_asset_lock_transition::accessors::AddressFundingFromAssetLockTransitionAccessorsV0;
use dpp::state_transition::identity_create_transition::accessors::IdentityCreateTransitionAccessorsV0;
use dpp::state_transition::shield_from_asset_lock_transition::accessors::ShieldFromAssetLockTransitionAccessorsV0;
use dpp::state_transition::identity_update_transition::accessors::IdentityUpdateTransitionAccessorsV0;
use dpp::state_transition::StateTransition;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::state_transition_action::StateTransitionAction;

/// Recheck an admitted lock against Drive without fetching a chain transaction
/// or verifying an instant lock against a different quorum set.
fn recheck_split_asset_lock<C: CoreRPCLike>(
    platform: &PlatformRef<C>,
    input: &ExecutionInput,
    proof: &AssetLockProof,
    authorization: &dyn StateTransitionAuthorization,
    context: &mut StateTransitionExecutionContext,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    let st = input.state_transition();
    let (mut hasher, _) = input
        .asset_lock_signing_message()?
        .into_hasher_and_fee_length();
    let minimum = st.required_asset_lock_balance_for_processing_start(platform_version)?;
    let checked = proof.verify_is_not_spent_and_has_enough_balance(
        platform,
        &mut hasher,
        minimum,
        None,
        platform_version,
    )?;
    if !checked.is_valid() {
        return Ok(SimpleConsensusValidationResult::new_with_errors(
            checked.errors,
        ));
    }
    let stored = checked.data.as_ref();
    if platform_version.dpp.methods.archive_fee.is_some() {
        let result = recheck_asset_lock(
            platform,
            st,
            proof,
            stored,
            minimum,
            context,
            platform_version,
        )?;
        if !result.is_valid() {
            return Ok(result);
        }
    }

    // A partially consumed lock has a state-resolved key. An instant proof
    // carries its output. Only Core knows a fresh chain lock's immutable key.
    let script = match (stored, proof) {
        (Some(value), _) => Some(ScriptBuf(value.tx_out_script().clone())),
        (None, AssetLockProof::Instant(instant)) => Some(
            instant
                .output()
                .ok_or(ExecutionError::CorruptedCodeExecution(
                    "instant lock without its output",
                ))?
                .script_pubkey
                .clone(),
        ),
        (None, AssetLockProof::Chain(_)) => None,
    };
    if let Some(script) = script {
        let hash = script.p2pkh_public_key_hash_bytes().ok_or_else(|| {
            ExecutionError::CorruptedCachedState("expected a P2PKH asset lock output".into())
        })?;
        let executed = AssetLockTransitionRef::from_transition(st).ok_or(
            ExecutionError::CorruptedCodeExecution("expected an asset lock transition on recheck"),
        )?;
        let result = authorization.authorize_asset_lock_signature(
            executed,
            hasher.hash_bytes().as_slice(),
            hash,
            platform_version,
        )?;
        if !result.is_valid() {
            return Ok(result);
        }
    }
    if let StateTransition::IdentityCreate(create) = st {
        let result = authorization.authorize_proofs_of_possession(
            create.public_keys(),
            input.split_signed_part()?,
            platform_version,
        )?;
        if !result.is_valid() {
            return Ok(result);
        }
        return validate_public_key_hashes_not_in_state_for_check_tx(
            create.public_keys(),
            platform.drive,
            platform_version,
        );
    }
    if let StateTransition::ShieldFromAssetLock(shield) = st {
        if let Some(refusal) = validate_nullifiers(
            platform.drive,
            &shield.nullifiers(),
            None,
            &mut vec![],
            platform_version,
        )? {
            return Ok(SimpleConsensusValidationResult::new_with_errors(
                refusal.errors,
            ));
        }
    }
    Ok(SimpleConsensusValidationResult::new())
}

/// Both levels read current state. An asset lock recheck needs no execution event.
pub(in crate::execution) fn split_check_tx_event<'a, C: CoreRPCLike>(
    platform: &'a PlatformRef<C>,
    execution_input: &ExecutionInput,
    authorization: &dyn StateTransitionAuthorization,
    level: CheckTxLevel,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<Option<CheckTxExecutionEvent<'a>>>, Error> {
    let st = execution_input.state_transition();
    let last = platform.state.last_block_info();
    // As in the legacy form: free here, charged for in a block
    let result = validate_identity_public_keys_not_expired(
        st.public_keys_in_creation(),
        last,
        platform_version,
    )?;
    if !result.is_valid() {
        return Ok(ConsensusValidationResult::new_with_errors(result.errors));
    }
    let next = next_block_info(last);
    let checked = validate_before_proofs(
        platform,
        last,
        execution_input,
        authorization,
        None,
        platform_version,
    )?;
    if !checked.is_valid() {
        return Ok(ConsensusValidationResult::new_with_errors(checked.errors));
    }
    let PreExecution {
        maybe_identity,
        remaining_address_balances,
        state_transition_execution_context: mut context,
    } = checked.into_data()?;
    if matches!(level, CheckTxLevel::Recheck) {
        // Address funding exposes its proof separately from the transition enum.
        let proof = match st {
            StateTransition::AddressFundingFromAssetLock(funding) => {
                Some(funding.asset_lock_proof())
            }
            _ => st.optional_asset_lock_proof(),
        };
        if let Some(proof) = proof {
            let result = recheck_split_asset_lock(
                platform,
                execution_input,
                proof,
                authorization,
                &mut context,
                platform_version,
            )?;
            return Ok(ConsensusValidationResult::new_with_data_and_errors(
                None,
                result.errors,
            ));
        }
    }
    let identity = maybe_identity.as_ref();
    let result = validate_contract_schema_patterns_for_check_tx(st, platform_version)?;
    if !result.is_valid() {
        return Ok(ConsensusValidationResult::new_with_errors(result.errors));
    }
    if st.has_advanced_structure_validation_without_state() {
        let result = validate_advanced_structure(
            execution_input,
            authorization,
            identity.ok_or(ExecutionError::CorruptedCodeExecution(
                "advanced structure needs a signing identity",
            ))?,
            &mut context,
            platform_version,
        )?;
        if !result.is_valid() {
            return Ok(ConsensusValidationResult::new_with_errors(result.errors));
        }
    }
    if let StateTransition::IdentityUpdate(update) = st {
        let ids = update.public_key_ids_to_disable();
        if !ids.is_empty() {
            let result = validate_identity_public_key_ids_exist_in_state(
                update.identity_id(),
                ids,
                platform.drive,
                &mut context,
                None,
                platform_version,
            )?;
            if !result.is_valid() {
                return Ok(ConsensusValidationResult::new_with_errors(result.errors));
            }
        }
    }

    // The transform checks funding, anchors and nullifiers. A sponsor-dependent
    // batch also needs full state validation to establish who can pay.
    let sponsored = match identity {
        Some(identity) => st.relies_on_gas_sponsor_to_pay(
            identity,
            context.archive_fee(platform_version)?,
            platform_version,
        )?,
        None => false,
    };
    let result = match st {
        StateTransition::Batch(batch) if sponsored => batch
            .transform_into_action_validating_against_state_for_check_tx(
                execution_input.form(),
                platform,
                &next,
                identity,
                ValidationMode::CheckTx,
                &mut context,
                None,
            ),
        _ => transform_into_action(
            execution_input,
            authorization,
            platform,
            if matches!(st, StateTransition::Batch(_)) {
                &next
            } else {
                last
            },
            &remaining_address_balances,
            identity,
            ValidationMode::CheckTx,
            &mut context,
            None,
        ),
    }?;
    if !result.is_valid_with_data() {
        return Ok(ConsensusValidationResult::new_with_errors(result.errors));
    }
    let mut action = result.into_data()?;
    // A principal shortfall pays a penalty without creating outputs. On success
    // retain the original output indices, including a possible zero remainder.
    if let (
        Some(_),
        StateTransition::AddressFundingFromAssetLock(funding),
        StateTransitionAction::AddressFundingFromAssetLock(funding_action),
    ) = (platform_version.dpp.methods.archive_fee, st, &action)
    {
        let result = funding
            .validate_advanced_structure_from_state_for_address_funding_from_asset_lock_transition(
                funding_action.clone(),
                &mut context,
                platform_version,
            )?;
        if !result.is_valid() {
            if let Some(penalty @ StateTransitionAction::PartiallyUseAssetLockAction(_)) =
                result.data
            {
                action = penalty;
            } else {
                return Ok(ConsensusValidationResult::new_with_errors(result.errors));
            }
        }
    }
    if st.requires_advanced_structure_validation_with_state_on_check_tx() {
        let result = validate_advanced_structure_from_state(
            execution_input,
            authorization,
            last,
            platform.config.network,
            &action,
            identity,
            &mut context,
            platform_version,
        )?;
        if !result.is_valid() {
            return Ok(ConsensusValidationResult::new_with_errors(result.errors));
        }
    }

    // A shield from an asset lock already passed through the bundle authorizer
    // in its transform. Here the authorizer checks signatures and defers proofs.
    if st.has_shielded_proof_validation()
        || execution_input.has_split_batch_bundles()
        || matches!(st, StateTransition::ShieldFromIdentity(_))
    {
        let result = validate_shielded_proof(
            ShieldedProofToCheck::ExecutionInput {
                execution_input,
                authorization,
            },
            platform_version,
        )?;
        if !result.is_valid() {
            return Ok(ConsensusValidationResult::new_with_errors(result.errors));
        }
    }
    if let Some(keys) = st.public_keys_in_creation_field() {
        let result = validate_public_key_hashes_not_in_state_for_check_tx(
            keys,
            platform.drive,
            platform_version,
        )?;
        if !result.is_valid() {
            return Ok(ConsensusValidationResult::new_with_errors(result.errors));
        }
    }
    // And the contract bounds of those keys, which the first check judges for either form
    // before the fee estimate prices the references of a bound key.
    if matches!(level, CheckTxLevel::FirstTimeCheck) {
        let result = validate_added_keys_contract_bounds_for_check_tx(
            st,
            platform,
            &mut context,
            platform_version,
        )?;
        if !result.is_valid() {
            return Ok(ConsensusValidationResult::new_with_errors(result.errors));
        }
    }
    let mut reservation = CheckTxReservation::default();
    if let (StateTransition::Batch(batch), true, Some(identity)) = (st, sponsored, identity) {
        let result = st.validate_identity_minimum_balance_once_gas_payer_is_known(
            identity,
            &action,
            context.archive_fee(platform_version)?,
            platform_version,
        )?;
        if !result.is_valid() {
            return Ok(ConsensusValidationResult::new_with_errors(result.errors));
        }
        let positions = prepare_batch_action(batch, execution_input, Some(&mut action))?;
        let result = validate_batch_state(
            batch,
            execution_input.form(),
            &positions,
            authorization,
            Some(action),
            &platform.into(),
            ValidationMode::CheckTx,
            &next,
            &mut context,
            None,
            platform_version,
        )?;
        if !result.is_valid() {
            return Ok(ConsensusValidationResult::new_with_errors(result.errors));
        }
        action = result.into_data()?;
    } else if st.validates_full_state_on_check_tx() {
        let result = st.validate_state(
            Some(action),
            platform,
            ValidationMode::CheckTx,
            last,
            &mut context,
            None,
        )?;
        if !result.is_valid() {
            return Ok(ConsensusValidationResult::new_with_errors(result.errors));
        }
        action = result.into_data()?;
    } else {
        // As in the legacy form: the pool reads of a batch whose state is left to the block
        let result = validate_token_pool_state_left_to_the_block(
            st,
            execution_input.form(),
            platform,
            &mut context,
            platform_version,
        )?;
        if !result.is_valid() {
            return Ok(ConsensusValidationResult::new_with_errors(result.errors));
        }
        reservation = reserve_unvalidated_state_work(&action, platform, platform_version)?;
    }

    // Even a batch whose state was validated above asks no predicate in check tx
    reservation.extend(predicate_reservation(
        &action,
        platform.drive,
        platform.state.last_block_info(),
        platform_version,
    )?);
    let reserved_bounds = reservation.bounds.clone();
    let unreserved_reads = reservation.unreserved_reads;
    context.add_operations(reservation.into_operations());

    let event = ExecutionEvent::create_from_state_transition_action(
        action,
        maybe_identity,
        platform.state.last_committed_block_epoch_ref(),
        context,
        platform_version,
    )?;
    Ok(ConsensusValidationResult::new_with_data(Some(
        CheckTxExecutionEvent {
            event,
            reserved_bounds,
            unreserved_reads,
        },
    )))
}
