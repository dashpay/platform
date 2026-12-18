use super::item::BatchItemView;
use super::settlement::Settlement;
use crate::error::{execution::ExecutionError, Error};
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::authorization::{
    ExecutionInput, IdentitySignatureAuthorization, TransitionForm,
};
use crate::execution::validation::state_transition::batch::validate_batch_basic_structure;
use crate::execution::validation::state_transition::processor::emergency_switches::StateTransitionEmergencySwitchValidationV0;
use crate::execution::validation::state_transition::processor::identity_balance::StateTransitionIdentityBalanceValidationV0;
use crate::execution::validation::state_transition::processor::identity_nonces::StateTransitionIdentityNonceValidationV0;
use crate::execution::validation::state_transition::processor::is_allowed::StateTransitionIsAllowedValidationV0;
use crate::execution::validation::state_transition::{
    recheck_batch_key, ValidateStateTransitionIdentitySignature, ValidationMode,
};
use crate::platform_types::platform::PlatformRef;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::signature::PublicKeyExpiredError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::fee::{fee_result::FeeResult, Credits};
use dpp::identifier::Identifier;
use dpp::identity::{IdentityPublicKey, PartialIdentity};
use dpp::state_transition::batch_transition::{
    accessors::DocumentsBatchTransitionAccessorsV0, BatchTransition,
};
use dpp::state_transition::{StateTransition, StateTransitionOwned};
use dpp::validation::{ConsensusValidationResult, SimpleConsensusValidationResult};
use dpp::version::PlatformVersion;
use drive::grovedb::TransactionArg;
use std::collections::BTreeMap;

/// A decided split transition still loads and meters its key. Only the signature
/// predicate itself has already been established by the proposal.
struct DecidedSignature;

impl IdentitySignatureAuthorization for DecidedSignature {
    fn authorize_identity_signature(
        &self,
        _: &StateTransition,
        _: &IdentityPublicKey,
        _: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        Ok(SimpleConsensusValidationResult::new())
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn validate<C: CoreRPCLike>(
    platform: &PlatformRef<C>,
    batch: &BatchTransition,
    input: &ExecutionInput,
    mode: ValidationMode,
    signature: Option<&dyn IdentitySignatureAuthorization>,
    block_info: &BlockInfo,
    context: &mut StateTransitionExecutionContext,
    tx: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<PartialIdentity>, Error> {
    // A multi-item refusal can leave the signer liable for the entire prefix.
    let floor = platform_version
        .drive_abci
        .validation_and_processing
        .state_transitions
        .batch_state_transition
        .identity_minimum_balance_pre_check;
    if floor != 2 {
        return Err(ExecutionError::UnknownVersionMismatch {
            method: "process_batch: identity minimum balance pre check".to_string(),
            known_versions: vec![2],
            received: floor,
        }
        .into());
    }
    let st = input.state_transition();
    let signed = if mode == ValidationMode::RecheckTx && input.form() == TransitionForm::Legacy {
        recheck_batch_key(st, platform.drive, context, platform_version)?
    } else {
        let allowed = st.validate_is_allowed(platform_version)?;
        if !allowed.is_valid() {
            return Ok(ConsensusValidationResult::new_with_errors(allowed.errors));
        }
        st.validate_state_transition_identity_signed(
            platform.drive,
            true,
            false,
            signature.unwrap_or(&DecidedSignature),
            tx,
            context,
            platform_version,
        )?
    };
    if !signed.is_valid() {
        return Ok(signed);
    }
    let identity = signed.into_data()?;
    if let Some(key) = context.signing_key_limits() {
        if let Some(expiry) = key.expires_at {
            if block_info.time_ms >= expiry {
                return Ok(ConsensusValidationResult::new_with_error(
                    PublicKeyExpiredError::new(key.key_id, expiry, block_info.time_ms).into(),
                ));
            }
        }
    }
    // The identity-signed check also rejects a spent key budget.
    let switches = st.validate_emergency_switches(
        Some(&identity),
        platform.state,
        block_info.time_ms,
        platform_version,
    )?;
    if !switches.is_valid() {
        return Ok(ConsensusValidationResult::new_with_errors(switches.errors));
    }
    let nonces = st.validate_identity_nonces(
        &platform.into(),
        platform.state.last_block_info(),
        tx,
        context,
        platform_version,
    )?;
    if !nonces.is_valid() {
        return Ok(ConsensusValidationResult::new_with_errors(nonces.errors));
    }
    if mode != ValidationMode::RecheckTx {
        let basic = validate_batch_basic_structure(batch, Some(input), platform_version)?;
        if !basic.is_valid() {
            return Ok(ConsensusValidationResult::new_with_errors(basic.errors));
        }
    }
    let bytes = input.identity_archive_bytes(&identity)?;
    context.set_archive_bytes(bytes);
    let witness_fee = BatchTransition::witness_processing_fee(bytes, platform_version)?;
    if witness_fee != 0 {
        context.add_operation(ValidationOperation::PrecalculatedOperation(
            FeeResult::new_from_processing_fee(witness_fee),
        ));
    }
    let balance =
        st.validate_identity_minimum_balance_pre_check(&identity, bytes, platform_version)?;
    if !balance.is_valid() {
        return Ok(ConsensusValidationResult::new_with_errors(balance.errors));
    }
    Ok(ConsensusValidationResult::new_with_data(identity))
}

/// Build the same one-item views and price the same opening reads for
/// admission and execution, before any member can change the balances.
#[allow(clippy::too_many_arguments)]
pub(crate) fn open<C: CoreRPCLike>(
    platform: &PlatformRef<C>,
    batch: &BatchTransition,
    input: &ExecutionInput,
    identity: &PartialIdentity,
    mut overhead: StateTransitionExecutionContext,
    block_info: &BlockInfo,
    tx: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<(Vec<BatchItemView>, Settlement), Error> {
    let views = (0..batch.transitions_len())
        .map(|i| BatchItemView::new(input, i))
        .collect::<Result<Vec<_>, _>>()?;
    let sponsors = opening_balances(
        platform,
        &views,
        block_info,
        &mut overhead,
        tx,
        platform_version,
    )?;
    let settlement = Settlement::new(
        sponsors,
        batch,
        input.form(),
        identity,
        platform.state.last_committed_block_epoch_ref(),
        overhead,
        platform.drive,
        tx,
        block_info,
        platform_version,
    )?;
    Ok((views, settlement))
}

pub(crate) fn opening_balances<C: CoreRPCLike>(
    platform: &PlatformRef<C>,
    views: &[BatchItemView],
    block_info: &BlockInfo,
    context: &mut StateTransitionExecutionContext,
    tx: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<BTreeMap<Identifier, Credits>, Error> {
    let mut sponsors = BTreeMap::new();
    for view in views {
        let batch = view.batch()?;
        if !batch.requests_gas_sponsorship() {
            continue;
        }
        let Some(member) = batch.first_transition() else {
            continue;
        };
        // Meter the opening read separately. The item must resolve its contract
        // against the state left by earlier members, including contract updates.
        let (fee, contract) = platform.drive.get_contract_with_fetch_info_and_fee(
            member.data_contract_id().to_buffer(),
            Some(&block_info.epoch),
            false,
            tx,
            platform_version,
        )?;
        context.add_operation(ValidationOperation::PrecalculatedOperation(fee.ok_or(
            ExecutionError::CorruptedCodeExecution(
                "missing fee for a metered sponsor contract read",
            ),
        )?));
        // Missing contracts are judged by the item's transform, in wire order.
        let Some(contract) = contract else {
            continue;
        };
        let owner = contract.contract.owner_id();
        if owner != batch.owner_id() && !sponsors.contains_key(&owner) {
            let (balance, fee) = platform.drive.fetch_identity_balance_with_costs(
                owner.to_buffer(),
                block_info,
                true,
                tx,
                platform_version,
            )?;
            context.add_operation(ValidationOperation::PrecalculatedOperation(fee));
            sponsors.insert(owner, balance.unwrap_or_default());
        }
    }
    Ok(sponsors)
}
