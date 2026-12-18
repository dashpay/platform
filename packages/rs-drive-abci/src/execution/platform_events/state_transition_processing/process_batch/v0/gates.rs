use super::item::BatchItemView;
use crate::error::{execution::ExecutionError, Error};
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::authorization::{
    ExecutionInput, IdentitySignatureAuthorization,
};
use crate::execution::validation::state_transition::batch::validate_batch_basic_structure;
use crate::execution::validation::state_transition::processor::emergency_switches::StateTransitionEmergencySwitchValidationV0;
use crate::execution::validation::state_transition::processor::identity_nonces::StateTransitionIdentityNonceValidationV0;
use crate::execution::validation::state_transition::processor::is_allowed::StateTransitionIsAllowedValidationV0;
use crate::execution::validation::state_transition::ValidateStateTransitionIdentitySignature;
use crate::platform_types::platform::PlatformRef;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::signature::PublicKeyExpiredError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::fee::{archive_fee::ArchiveBytes, fee_result::FeeResult, Credits};
use dpp::identifier::Identifier;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{IdentityPublicKey, PartialIdentity};
use dpp::state_transition::batch_transition::{
    accessors::DocumentsBatchTransitionAccessorsV0, BatchTransition,
};
use dpp::state_transition::{StateTransition, StateTransitionOwned};
use dpp::validation::{ConsensusValidationResult, SimpleConsensusValidationResult};
use dpp::version::PlatformVersion;
use drive::grovedb::Transaction;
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
pub(super) fn validate<C: CoreRPCLike>(
    platform: &PlatformRef<C>,
    batch: &BatchTransition,
    input: &ExecutionInput,
    signature: Option<&dyn IdentitySignatureAuthorization>,
    block_info: &BlockInfo,
    context: &mut StateTransitionExecutionContext,
    tx: &Transaction,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<PartialIdentity>, Error> {
    let st = input.state_transition();
    let allowed = st.validate_is_allowed(platform_version)?;
    if !allowed.is_valid() {
        return Ok(ConsensusValidationResult::new_with_errors(allowed.errors));
    }
    let signed = st.validate_state_transition_identity_signed(
        platform.drive,
        true,
        false,
        signature.unwrap_or(&DecidedSignature),
        Some(tx),
        context,
        platform_version,
    )?;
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
        Some(tx),
        context,
        platform_version,
    )?;
    if !nonces.is_valid() {
        return Ok(ConsensusValidationResult::new_with_errors(nonces.errors));
    }
    let basic = validate_batch_basic_structure(batch, Some(input), platform_version)?;
    if !basic.is_valid() {
        return Ok(ConsensusValidationResult::new_with_errors(basic.errors));
    }
    let declared_witness_bytes = if let Some(declared) = input.batch_witness() {
        let key = st
            .signature_public_key_id()
            .and_then(|id| identity.loaded_public_keys.get(&id))
            .ok_or(ExecutionError::CorruptedCodeExecution(
                "missing validated batch signing key",
            ))?;
        declared.total(Some(key.key_type()))?
    } else {
        0
    };
    let bytes = ArchiveBytes {
        tx_bytes: input.tx_bytes(),
        declared_witness_bytes,
    };
    context.set_archive_bytes(bytes);
    let witness_fee = BatchTransition::witness_processing_fee(bytes, platform_version)?;
    if witness_fee != 0 {
        context.add_operation(ValidationOperation::PrecalculatedOperation(
            FeeResult::new_from_processing_fee(witness_fee),
        ));
    }
    let funds = identity
        .balance
        .ok_or(ExecutionError::CorruptedCodeExecution(
            "missing batch balance",
        ))?;
    let balance = match platform_version
        .drive_abci
        .validation_and_processing
        .state_transitions
        .batch_state_transition
        .identity_minimum_balance_pre_check
    {
        2 => batch.validate_batch_fee_floor_v2(funds, bytes, platform_version)?,
        version => {
            return Err(ExecutionError::UnknownVersionMismatch {
                method: "batch signer floor".into(),
                known_versions: vec![2],
                received: version,
            }
            .into())
        }
    };
    if !balance.is_valid() {
        return Ok(ConsensusValidationResult::new_with_errors(balance.errors));
    }
    Ok(ConsensusValidationResult::new_with_data(identity))
}

pub(super) fn opening_balances<C: CoreRPCLike>(
    platform: &PlatformRef<C>,
    views: &[BatchItemView],
    block_info: &BlockInfo,
    context: &mut StateTransitionExecutionContext,
    tx: &Transaction,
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
            Some(tx),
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
                Some(tx),
                platform_version,
            )?;
            context.add_operation(ValidationOperation::PrecalculatedOperation(fee));
            sponsors.insert(owner, balance.unwrap_or_default());
        }
    }
    Ok(sponsors)
}
