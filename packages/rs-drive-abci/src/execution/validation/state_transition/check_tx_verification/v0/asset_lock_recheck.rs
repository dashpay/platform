use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::processor::address_balances_and_nonces::StateTransitionAddressBalancesAndNoncesValidation;
use crate::execution::validation::state_transition::spendable_after_top_up;
use crate::platform_types::platform::PlatformRef;
use dpp::address_funds::fee_strategy::deduct_fee_from_inputs_and_outputs::deduct_fee_from_outputs_or_remaining_balance_of_inputs;
use dpp::asset_lock::reduced_asset_lock_value::{AssetLockValue, AssetLockValueGettersV0};
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::consensus::basic::identity::IdentityAssetLockTransactionOutPointNotEnoughBalanceError;
use dpp::consensus::state::address_funds::AddressesNotEnoughFundsError;
use dpp::consensus::state::identity::IdentityInsufficientBalanceError;
use dpp::fee::Credits;
use dpp::prelude::AssetLockProof;
use dpp::shielded::compute_minimum_shielded_fee;
use dpp::state_transition::address_funding_from_asset_lock_transition::accessors::AddressFundingFromAssetLockTransitionAccessorsV0;
use dpp::state_transition::identity_topup_transition::accessors::IdentityTopUpTransitionAccessorsV0;
use dpp::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition;
use dpp::state_transition::{
    StateTransition, StateTransitionAddressesFeeStrategy, StateTransitionWitnessSigned,
};
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;

/// Check the lock's own floor independently of the payer's ability to cover
/// the archive fee. A recheck has no metered estimate to add to that fee.
pub(in crate::execution::validation::state_transition::check_tx_verification) fn recheck_asset_lock<
    C,
>(
    platform: &PlatformRef<C>,
    transition: &StateTransition,
    proof: &AssetLockProof,
    stored: Option<&AssetLockValue>,
    minimum: Credits,
    context: &mut StateTransitionExecutionContext,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    // A fresh chain proof defers the lock value to Core. Address balances and
    // nonces are already known from the committed Platform state.
    let inputs = if matches!(transition, StateTransition::AddressFundingFromAssetLock(_)) {
        let balances = transition.validate_address_balances_and_nonces(
            platform.drive,
            context,
            None,
            platform_version,
        )?;
        if !balances.is_valid() {
            return Ok(SimpleConsensusValidationResult::new_with_errors(
                balances.errors,
            ));
        }
        balances.into_data()?
    } else {
        Default::default()
    };
    let (initial, available) = match (stored, proof) {
        (Some(value), _) => (value.initial_credit_value(), value.remaining_credit_value()),
        (None, AssetLockProof::Instant(instant)) => {
            let output = instant.output().ok_or(Error::Execution(
                ExecutionError::CorruptedCodeExecution("instant lock without its output"),
            ))?;
            let credits = output
                .value
                .checked_mul(CREDITS_PER_DUFF)
                .ok_or(ProtocolError::Overflow("asset lock value"))?;
            (credits, credits)
        }
        // Only Core knows this value. Block validation fetches it before settlement.
        (None, AssetLockProof::Chain(_)) => return Ok(SimpleConsensusValidationResult::new()),
    };
    let outpoint =
        proof
            .out_point()
            .ok_or(Error::Execution(ExecutionError::CorruptedCodeExecution(
                "missing asset lock outpoint",
            )))?;
    let insufficient = |required| {
        SimpleConsensusValidationResult::new_with_error(
            IdentityAssetLockTransactionOutPointNotEnoughBalanceError::new(
                outpoint.txid,
                outpoint.vout as usize,
                initial,
                available,
                required,
            )
            .into(),
        )
    };
    if available < minimum {
        return Ok(insufficient(minimum));
    }
    let archive_fee = context.archive_fee(platform_version)?;
    match transition {
        StateTransition::IdentityCreate(_) => {
            if available < archive_fee {
                return Ok(insufficient(archive_fee));
            }
        }
        StateTransition::IdentityTopUp(top_up) => {
            let id = *top_up.identity_id();
            let spendable =
                spendable_after_top_up(platform.drive, id, available, None, platform_version)?;
            if spendable < archive_fee {
                return Ok(SimpleConsensusValidationResult::new_with_error(
                    IdentityInsufficientBalanceError::new(id, spendable, archive_fee).into(),
                ));
            }
        }
        StateTransition::ShieldFromAssetLock(shield) => {
            let (amount, actions) = match shield {
                ShieldFromAssetLockTransition::V0(v) => (v.value_balance, v.actions.len()),
                ShieldFromAssetLockTransition::V1(v) => (v.value_balance, v.actions.len()),
            };
            let compute = compute_minimum_shielded_fee(actions, platform_version)?;
            let required = amount
                .checked_add(compute)
                .and_then(|v| v.checked_add(minimum))
                .and_then(|v| v.checked_add(archive_fee))
                .ok_or(ProtocolError::Overflow("shield funding requirement"))?;
            if available < required {
                return Ok(insufficient(required));
            }
        }
        StateTransition::AddressFundingFromAssetLock(funding) => {
            let total = funding
                .inputs()
                .values()
                .try_fold(available, |sum, (_, amount)| sum.checked_add(*amount))
                .ok_or(ProtocolError::Overflow("asset lock funding inputs"))?;
            let explicit = funding
                .outputs()
                .values()
                .flatten()
                .try_fold(0u64, |sum, amount| sum.checked_add(*amount))
                .ok_or(ProtocolError::Overflow("asset lock funding outputs"))?;
            let Some(remainder) = total.checked_sub(explicit) else {
                // A principal shortfall creates no outputs. The partial-use action
                // caps the archive charge at the lock balance even with funded inputs.
                if available < archive_fee {
                    return Ok(insufficient(archive_fee));
                }
                return Ok(SimpleConsensusValidationResult::new());
            };
            // Keep zero remainders so ReduceOutput indexes the same map as resolved_outputs().
            let outputs = funding
                .outputs()
                .iter()
                .map(|(address, value)| (*address, value.unwrap_or(remainder)))
                .collect();
            let deduction = deduct_fee_from_outputs_or_remaining_balance_of_inputs(
                inputs.clone(),
                outputs,
                funding.fee_strategy(),
                archive_fee,
                platform_version,
            )?;
            if !deduction.fee_fully_covered {
                return Ok(SimpleConsensusValidationResult::new_with_error(
                    AddressesNotEnoughFundsError::new(inputs, archive_fee).into(),
                ));
            }
        }
        _ => {
            return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                "unexpected asset lock transition",
            )))
        }
    }
    Ok(SimpleConsensusValidationResult::new())
}
