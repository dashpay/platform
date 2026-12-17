use super::v0::{
    next_block_info, reserve_unvalidated_state_work, validate_public_key_hashes_not_in_state_for_check_tx,
};
use super::CheckTxExecutionEvent;
use crate::error::{execution::ExecutionError, Error};
use crate::execution::types::execution_event::ExecutionEvent;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContextMethodsV0;
use crate::execution::validation::state_transition::authorization::{
    ExecutionInput, StateTransitionAuthorization,
};
use crate::execution::validation::state_transition::batch::{
    validate_batch_state, BatchTransitionCheckTxStateValidatingTransformer,
};
use crate::execution::validation::state_transition::common::validate_identity_public_key_ids_exist_in_state::validate_identity_public_key_ids_exist_in_state;
use crate::execution::validation::state_transition::processor::advanced_structure_with_state::StateTransitionStructureKnownInStateValidationV0;
use crate::execution::validation::state_transition::processor::advanced_structure_without_state::StateTransitionAdvancedStructureValidationV0;
use crate::execution::validation::state_transition::processor::identity_balance::StateTransitionIdentityBalanceValidationV0;
use crate::execution::validation::state_transition::processor::state::StateTransitionStateValidation;
use crate::execution::validation::state_transition::processor::traits::shielded_proof::{
    validate_shielded_proof, ShieldedProofToCheck, StateTransitionHasShieldedProofValidationV0,
};
use crate::execution::validation::state_transition::processor::v1::{
    transform_into_action, validate_advanced_structure, validate_advanced_structure_from_state, validate_before_proofs, PreExecution,
};
use crate::execution::validation::state_transition::state_transitions::data_contract_common::check_tx_schema_patterns::validate_contract_schema_patterns_for_check_tx;
use crate::execution::validation::state_transition::ValidationMode;
use crate::platform_types::platform::PlatformRef;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::rpc::core::CoreRPCLike;
use dpp::prelude::ConsensusValidationResult;
use dpp::state_transition::identity_update_transition::accessors::IdentityUpdateTransitionAccessorsV0;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;

/// Both admission levels read current state and estimate the fee. Only cryptographic
/// verification is reusable, and only for the same pair and resolved keys.
pub(in crate::execution) fn split_check_tx_event<'a, C: CoreRPCLike>(
    platform: &'a PlatformRef<C>,
    execution_input: &ExecutionInput,
    authorization: &dyn StateTransitionAuthorization,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<CheckTxExecutionEvent<'a>>, Error> {
    let st = execution_input.state_transition();
    let last = platform.state.last_block_info();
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
    let mut reserved_bounds = Vec::new();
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
        let result = validate_batch_state(
            batch,
            execution_input,
            authorization,
            Some(action),
            &platform.into(),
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
        let reservation = reserve_unvalidated_state_work(&action, platform, platform_version)?;
        reserved_bounds = reservation.bounds.clone();
        context.add_operations(reservation.into_operations());
    }

    let event = ExecutionEvent::create_from_state_transition_action(
        action,
        maybe_identity,
        platform.state.last_committed_block_epoch_ref(),
        context,
        platform_version,
    )?;
    Ok(ConsensusValidationResult::new_with_data(
        CheckTxExecutionEvent {
            event,
            reserved_bounds,
        },
    ))
}
