//! Mempool admission prices isolated item views against committed state.
//! Only block execution judges the effects of earlier items.
use super::priority;
use crate::execution::validation::state_transition::batch::charge_drive_operations;
#[cfg(test)]
use crate::execution::platform_events::state_transition_processing::process_batch::v0::tests::check_tx::OMIT_POOL_READ_COST;
use crate::error::{execution::ExecutionError, Error};
use crate::execution::check_tx::v0::{committed_nonce, gas_wanted_without_reservations};
use crate::execution::check_tx::{CheckTxLevel, CheckTxResult};
use crate::execution::platform_events::state_transition_processing::process_batch::v0::gates;
use crate::execution::platform_events::state_transition_processing::process_batch::{
    eligible, enabled,
};
use crate::execution::types::execution_event::ExecutionEvent;
use crate::execution::types::state_transition_container::v0::{
    DecodedStateTransition, SuccessfullyDecodedStateTransition,
};
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::authorization::{
    ExecutionInput, IdentitySignatureAuthorization,
};
use crate::execution::validation::state_transition::check_tx_verification::v0::{
    next_block_info, reserve_unvalidated_state_work,
};
use crate::execution::validation::state_transition::processor::traits::shielded_proof::{
    check_batch_anchors, validate_batch_token_pool_nullifiers_unspent,
    StateTransitionHasShieldedProofValidationV0, StateTransitionShieldedProofValidationV0,
};
use crate::execution::validation::state_transition::ValidationMode;
use crate::platform_types::check_tx_proof_verifier::IdentityProofVerification;
use crate::platform_types::platform::{Platform, PlatformRef};
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::rpc::core::CoreRPCLike;
use dpp::consensus::ConsensusError;
use dpp::state_transition::StateTransition;
use dpp::util::hash::hash_single;
use dpp::validation::ConsensusValidationResult;
use dpp::version::{DefaultForPlatformVersion, PlatformVersion};

impl<C: CoreRPCLike> Platform<C> {
    /// Check a transaction in the legacy form, which carries its authorization itself.
    /// Generation 0 knows no batch of several items, so one is checked here, and generation 0
    /// checks every other transaction.
    pub(super) fn check_legacy_form(
        &self,
        raw_tx: &[u8],
        level: CheckTxLevel,
        platform: &PlatformRef<C>,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<CheckTxResult>, Error> {
        // Generation 0 decodes for itself, so nothing is decoded here while batches are off.
        if enabled(platform_version) {
            let raw = [raw_tx];
            let decoded: Vec<DecodedStateTransition> = self
                .decode_raw_state_transitions(&raw, platform_version)?
                .into();
            if let [DecodedStateTransition::SuccessfullyDecoded(
                SuccessfullyDecodedStateTransition {
                    decoded: transition,
                    ..
                },
            )] = decoded.as_slice()
            {
                if eligible(transition, platform_version) {
                    let mut result = CheckTxResult {
                        item_index: None,
                        level,
                        fee_result: None,
                        gas_wanted: 0,
                        unique_identifiers: transition.unique_identifiers(),
                        priority: priority(transition, raw_tx.len()),
                        state_transition_name: Some(transition.name().to_string()),
                        state_transition_hash: tracing::enabled!(tracing::Level::TRACE)
                            .then(|| hash_single(raw_tx)),
                    };
                    let errors = self.check_legacy_batch(
                        transition,
                        raw_tx,
                        &mut result,
                        platform,
                        platform_version,
                    )?;
                    return Ok(ConsensusValidationResult::new_with_data_and_errors(
                        result, errors,
                    ));
                }
            }
        }
        self.check_tx_v0(raw_tx, level, platform, platform_version)
    }

    fn check_legacy_batch(
        &self,
        transition: &StateTransition,
        raw_tx: &[u8],
        result: &mut CheckTxResult,
        platform: &PlatformRef<C>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<ConsensusError>, Error> {
        let input =
            ExecutionInput::from_legacy_form(transition, raw_tx.len() as u64, platform_version)?;
        let errors = self.check_batch(&input, transition, result, platform, platform_version)?;
        if !errors.is_empty() || matches!(result.level, CheckTxLevel::Recheck) {
            return Ok(errors);
        }
        let Some(key) = transition.shielded_proof_identity_nonce_admission_key() else {
            return Ok(vec![]);
        };
        let committed = committed_nonce(key, platform, platform_version)?;
        let permit = self
            .check_tx_proof_verifier
            .try_acquire_identity_nonce(
                key.cache_key(),
                committed,
                key.nonce(),
                hash_single(raw_tx),
                transition.shielded_proof_action_count(),
                platform_version.protocol_version,
            )
            .map_err(|refusal| Error::Execution(refusal.into()))?;
        let IdentityProofVerification::Required(permit) = permit else {
            return Ok(vec![]);
        };
        let proof = transition.validate_shielded_proof(platform_version)?;
        if proof.is_valid() {
            permit.mark_verified();
        }
        Ok(proof.errors)
    }

    pub(super) fn check_batch(
        &self,
        input: &ExecutionInput,
        signature: &dyn IdentitySignatureAuthorization,
        result: &mut CheckTxResult,
        platform: &PlatformRef<C>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<ConsensusError>, Error> {
        let StateTransition::Batch(batch) = input.state_transition() else {
            return Err(ExecutionError::CorruptedCodeExecution("missing batch content").into());
        };
        let mode = match result.level {
            CheckTxLevel::FirstTimeCheck => ValidationMode::CheckTx,
            CheckTxLevel::Recheck => ValidationMode::RecheckTx,
        };
        let block = next_block_info(platform.state.last_block_info());
        let mut overhead =
            StateTransitionExecutionContext::default_for_platform_version(platform_version)?;
        let gates = gates::validate(
            platform,
            batch,
            input,
            mode,
            Some(signature),
            &block,
            &mut overhead,
            None,
            platform_version,
        )?;
        if !gates.is_valid() {
            return Ok(gates.errors);
        }
        let identity = gates.into_data()?;
        let (views, mut settlement) = gates::open(
            platform,
            batch,
            input,
            &identity,
            overhead,
            &block,
            None,
            platform_version,
        )?;
        let epoch = platform.state.last_committed_block_epoch_ref();
        let mut bounds = vec![];
        let mut first_shortfall = None;
        for view in views {
            let index = view.member_index;
            result.item_index = Some(
                u32::try_from(index).map_err(|_| ExecutionError::Overflow("batch member index"))?,
            );
            if let Some(error) =
                settlement.before_item(index, view.batch()?, view.form, platform_version)?
            {
                return Ok(vec![error]);
            }
            let mut context =
                StateTransitionExecutionContext::default_for_platform_version(platform_version)?;
            let prepared = view.prepare(
                platform,
                &identity,
                &settlement.sponsors,
                mode,
                &block,
                &mut context,
                None,
                platform_version,
            )?;
            if !prepared.is_valid() {
                return Ok(prepared.errors);
            }
            // Admission skips the action's state validation. Meter its pool reads on
            // the same item so its payer, the bid and the refusal reserve include them.
            let mut reads = vec![];
            let probe = validate_batch_token_pool_nullifiers_unspent(
                view.batch()?,
                platform.drive,
                &mut reads,
                platform_version,
            )?;
            if !probe.is_valid() {
                return Ok(probe.errors);
            }
            let anchor = check_batch_anchors(
                view.batch()?,
                view.form,
                platform.drive,
                &mut reads,
                platform_version,
            )?;
            if !anchor.is_valid() {
                return Ok(anchor.errors);
            }
            #[cfg(test)]
            if OMIT_POOL_READ_COST.get() {
                reads.clear();
            }
            charge_drive_operations(
                platform.drive,
                &block,
                &mut context,
                reads,
                platform_version,
            )?;
            let action = prepared.into_data()?;
            let reservation = reserve_unvalidated_state_work(&action, platform, platform_version)?;
            bounds.extend(reservation.bounds.iter().cloned());
            context.add_operations(reservation.into_operations());
            let event = ExecutionEvent::create_from_state_transition_action(
                action,
                Some(identity.clone()),
                epoch,
                context,
                platform_version,
            )?;
            if let Some(error) = settlement.admit(self, event, &block, platform_version)? {
                return Ok(vec![error]);
            }
            if first_shortfall.is_none() && settlement.admission_shortfall().is_some() {
                first_shortfall = result.item_index;
            }
        }
        result.item_index = first_shortfall;
        let estimate = settlement.estimate()?;
        result.gas_wanted = gas_wanted_without_reservations(
            &estimate,
            &bounds,
            input.state_transition().user_fee_increase(),
            platform_version,
        )?;
        result.fee_result = Some(estimate);
        if let Some(error) = settlement.admission_shortfall() {
            return Ok(vec![error]);
        }
        Ok(vec![])
    }
}
