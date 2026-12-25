mod batch;

use super::priority::priority_of;
use super::{inactive_batch_error, CheckTxInput, CheckTxLevel, CheckTxResult};
use crate::error::{execution::ExecutionError, Error};
use crate::execution::platform_events::state_transition_processing::pair_decode_error::pair_decode_error;
use crate::execution::platform_events::state_transition_processing::process_batch::{
    eligible, enabled,
};
use crate::execution::types::execution_event::ExecutionEvent;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::validation::state_transition::authorization::{
    CheckTxAuthorization, ExecutionInput, ShieldedBundleAuthorization, SplitAuthorizationOutcome,
};
use crate::execution::validation::state_transition::check_tx_verification::split_check_tx_event;
use crate::execution::validation::state_transition::processor::traits::shielded_proof::{
    validate_batch_token_pool_nullifiers_unspent, ShieldedProofAdmissionKey,
    StateTransitionHasShieldedProofValidationV0,
};
use crate::execution::validation::state_transition::shielded_common::SignedBundles;
use crate::platform_types::block_proposal::witness_entry_size;
use crate::platform_types::check_tx_proof_verifier::IdentityProofVerification;
use crate::platform_types::platform::{Platform, PlatformRef};
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::rpc::core::CoreRPCLike;
use dpp::consensus::basic::state_transition::StateTransitionMaxSizeExceededError;
use dpp::consensus::basic::{decode::SerializedObjectParsingError, UnsupportedFeatureError};
use dpp::consensus::{signature::SignatureError, ConsensusError};
use dpp::fee::fee_result::FeeResult;
use dpp::state_transition::split_form::{
    DecodedStateTransition, SlotDeclaration, SplitStateTransition, SplitStateTransitionV0,
    ENVELOPE_MARKER,
};
use dpp::state_transition::StateTransition;
use dpp::util::hash::hash_single;
use dpp::validation::{ConsensusValidationResult, SimpleConsensusValidationResult};
use dpp::version::PlatformVersion;
use dpp::ProtocolError;

impl<C: CoreRPCLike> Platform<C> {
    pub(super) fn check_tx_v1(
        &self,
        input: CheckTxInput<'_>,
        level: CheckTxLevel,
        platform: &PlatformRef<C>,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<CheckTxResult>, Error> {
        let tx = input.transaction();
        let split = tx.first() == Some(&ENVELOPE_MARKER);
        let witness = match &input {
            CheckTxInput::Transaction(_) => &[][..],
            CheckTxInput::Pair(raw) => raw.witness.as_deref().unwrap_or_default(),
        };
        if !split && witness.is_empty() {
            return self.check_legacy_form(tx, level, platform, platform_version);
        }
        let id = hash_single(tx);
        let result = CheckTxResult {
            level,
            item_index: None,
            fee_result: None,
            gas_wanted: 0,
            unique_identifiers: vec![],
            priority: 0,
            state_transition_name: None,
            state_transition_hash: Some(id),
        };
        let refuse = |error| {
            Ok(ConsensusValidationResult::new_with_data_and_errors(
                result.clone(),
                vec![error],
            ))
        };
        if !split || witness.is_empty() {
            return refuse(
                SerializedObjectParsingError::new("transaction and witness form mismatch".into())
                    .into(),
            );
        }
        let CheckTxInput::Pair(raw) = input else {
            return refuse(
                SerializedObjectParsingError::new("missing split witness".into()).into(),
            );
        };
        // Only a committed witness can populate or hit a negative entry.
        // This cache holds no nonce and never grants admission.
        let verifier = &self.check_tx_proof_verifier;
        let cache_failures =
            enabled(platform_version) && matches!(level, CheckTxLevel::FirstTimeCheck);
        let committed = || {
            tx.get(2..)
                .is_some_and(|body| body.starts_with(&hash_single(witness)))
        };
        if cache_failures {
            if let Some(error) = verifier.rejected_split(id, platform_version.protocol_version) {
                if committed() {
                    return refuse(error);
                }
            }
        }
        // Never look up an admission by id before the decoder has matched the
        // sidecar to its commitment, even when Tenderdash marks this a recheck.
        let split = match raw.decode(None, platform_version) {
            Ok(DecodedStateTransition::Split(SplitStateTransition::V0(split))) => split,
            Ok(DecodedStateTransition::Legacy(_)) => {
                return refuse(
                    SerializedObjectParsingError::new("legacy transaction has a witness".into())
                        .into(),
                )
            }
            Err(ProtocolError::ConsensusError(error)) => return refuse(*error),
            Err(error) => {
                let error = pair_decode_error(error);
                if cache_failures && committed() {
                    verifier.reject_split(id, platform_version.protocol_version, error.clone());
                }
                return refuse(error);
            }
        };
        let checked = self.check_split(&split, witness, id, result, platform, platform_version);
        // Tenderdash retains a busy pair, but evicts a refusal or an internal error.
        let evicted = match &checked {
            Ok(validation) => !validation.is_valid(),
            Err(error) => !matches!(
                error,
                Error::Execution(ExecutionError::CheckTxProofVerificationBusy)
            ),
        };
        if matches!(level, CheckTxLevel::Recheck) && evicted {
            if let Some(key) = split
                .transition
                .shielded_proof_identity_nonce_admission_key()
            {
                self.check_tx_proof_verifier.release_split(
                    key.cache_key(),
                    key.nonce(),
                    id,
                    platform_version.protocol_version,
                );
            }
        }
        checked
    }

    fn check_split(
        &self,
        split: &SplitStateTransitionV0,
        witness: &[u8],
        id: [u8; 32],
        mut result: CheckTxResult,
        platform: &PlatformRef<C>,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<CheckTxResult>, Error> {
        let level = result.level;
        let height = platform
            .state
            .last_committed_block_height()
            .saturating_add(1);
        let inactive = || {
            let error = UnsupportedFeatureError::new(
                "split state transition".to_owned(),
                platform_version.protocol_version,
            )
            .into();
            Ok(ConsensusValidationResult::new_with_data_and_errors(
                result.clone(),
                vec![error],
            ))
        };
        if !platform.state.split_form_active_at_height(height)? {
            return inactive();
        }
        let max_witness_bytes = self.effective_max_witness_bytes(None, platform_version)?;
        if max_witness_bytes == 0 {
            return inactive();
        }
        if let Some(error) = inactive_batch_error(&split.transition, platform_version) {
            return Ok(ConsensusValidationResult::new_with_data_and_errors(
                result,
                vec![error],
            ));
        }
        let size = witness_entry_size(witness);
        if size > max_witness_bytes {
            let error =
                StateTransitionMaxSizeExceededError::new(size as u64, max_witness_bytes as u64);
            return Ok(ConsensusValidationResult::new_with_data_and_errors(
                result,
                vec![error.into()],
            ));
        }
        let input = match ExecutionInput::from_split_form(split, platform_version) {
            Ok(input) => input,
            Err(ProtocolError::ConsensusError(error)) => {
                return Ok(ConsensusValidationResult::new_with_data_and_errors(
                    result,
                    vec![*error],
                ))
            }
            Err(error) => return Err(error.into()),
        };
        let st = input.state_transition();
        result.state_transition_name = Some(st.name().to_string());
        let version = platform_version.protocol_version;
        let verifier = &self.check_tx_proof_verifier;
        let admitted = verifier.admitted_keys(id, version);
        let auth = CheckTxAuthorization::new(split, admitted, level, platform_version);
        let increase = st.user_fee_increase();
        let accepted = |mut result: CheckTxResult, priority_reduction: i64| {
            result.unique_identifiers = st.unique_identifiers();
            result.priority = priority_of(increase, split.transaction_len()) - priority_reduction;
            ConsensusValidationResult::new_with_data(result)
        };
        // Both admission paths finish with the same signed bundles, proof permits
        // and nonce lifetime. Only ordinary transitions have a single event to bill.
        let priced_event = if eligible(st, platform_version) {
            result.unique_identifiers = st.unique_identifiers();
            result.priority = priority_of(increase, split.transaction_len());
            let mut errors =
                self.check_batch(&input, &auth, &mut result, platform, platform_version)?;
            if errors.is_empty() && input.has_split_batch_bundles() {
                // Bind every RedPallas signature before taking a nonce or a weighted permit.
                errors = auth
                    .authorize_shielded_bundles(st, platform_version)?
                    .errors;
                if let Some(error) = errors
                    .first()
                    .filter(|_| matches!(level, CheckTxLevel::FirstTimeCheck))
                {
                    verifier.reject_split(id, version, error.clone());
                }
            } else if matches!(level, CheckTxLevel::FirstTimeCheck) {
                if let [error @ ConsensusError::SignatureError(
                    SignatureError::InvalidStateTransitionSignatureError(_),
                )] = errors.as_slice()
                {
                    verifier.reject_split(id, version, error.clone());
                }
            }
            if !errors.is_empty() {
                return Ok(ConsensusValidationResult::new_with_data_and_errors(
                    result, errors,
                ));
            }
            None
        } else {
            let event = split_check_tx_event(platform, &input, &auth, level, platform_version)?;
            if !event.is_valid() {
                return Ok(ConsensusValidationResult::new_with_data_and_errors(
                    result,
                    event.errors,
                ));
            }
            let Some(event) = event.into_data()? else {
                // Asset lock rechecks have no execution event or new fee estimate.
                return Ok(accepted(result, 0));
            };
            let fees = self.validate_fees_of_event(
                &event.event,
                platform.state.last_block_info(),
                None,
                platform_version,
            )?;
            if !fees.is_valid() {
                return Ok(ConsensusValidationResult::new_with_data_and_errors(
                    result,
                    fees.errors,
                ));
            }
            let estimate = fees.into_data()?;
            let sponsored = event.validate_state_unless_signer_covers_a_refusal(
                &estimate,
                platform,
                st,
                Some((&input, &auth)),
                level,
                platform_version,
            )?;
            if !sponsored.is_valid() {
                return Ok(ConsensusValidationResult::new_with_data_and_errors(
                    result,
                    sponsored.errors,
                ));
            }
            if let StateTransition::Batch(batch) = st {
                let nullifiers = validate_batch_token_pool_nullifiers_unspent(
                    batch,
                    platform.drive,
                    &mut vec![],
                    platform_version,
                )?;
                if !nullifiers.is_valid() {
                    return Ok(ConsensusValidationResult::new_with_data_and_errors(
                        result,
                        nullifiers.errors,
                    ));
                }
            }
            Some((event, estimate))
        };
        // A refusal here must not cost a proof check
        let priority_reduction = self.priority_reduction_of(st, platform_version)?;
        if !priority_reduction.is_valid() {
            return Ok(ConsensusValidationResult::new_with_data_and_errors(
                result,
                priority_reduction.errors,
            ));
        }
        let priority_reduction = priority_reduction.into_data()?;
        let (keys, pending) = auth.into_parts();
        if split
            .slots
            .iter()
            .any(|s| matches!(s, SlotDeclaration::ShieldedBundle { .. }))
        {
            if matches!(level, CheckTxLevel::FirstTimeCheck)
                && pending.is_none()
                && admitted.is_none()
            {
                return Err(ExecutionError::CorruptedCodeExecution(
                    "split bundle signatures were not checked",
                )
                .into());
            }
            let proof = self.check_split_proofs(st, id, pending, level, platform_version)?;
            if !proof.is_valid() {
                return Ok(ConsensusValidationResult::new_with_data_and_errors(
                    result,
                    proof.errors,
                ));
            }
        }

        if let Some((event, estimate)) = priced_event {
            let mut reserved = FeeResult::default();
            ValidationOperation::add_many_to_fee_result(
                &event.reserved_bounds,
                &mut reserved,
                platform_version,
            )?;
            reserved.apply_user_fee_increase(increase);
            result.gas_wanted = estimate
                .total_base_fee()
                .saturating_sub(reserved.total_base_fee());
            // Registration prices the right to register a contract, independently of
            // block resources. Fee validation generations from v2 include it in the
            // funding estimate; keep the full estimate for settlement.
            if let (
                2..,
                StateTransition::DataContractCreate(_) | StateTransition::DataContractUpdate(_),
                ExecutionEvent::Paid {
                    additional_fixed_fee_cost: Some(registration),
                    ..
                },
            ) = (
                platform_version
                    .drive_abci
                    .methods
                    .state_transition_processing
                    .validate_fees_of_event,
                st,
                &event.event,
            ) {
                result.gas_wanted = result.gas_wanted.saturating_sub(*registration);
            }
            result.fee_result = Some(estimate);
        }
        if matches!(level, CheckTxLevel::FirstTimeCheck) {
            verifier.admit_split(id, keys, version);
        }
        Ok(accepted(result, priority_reduction))
    }

    /// First-time checks reach this point after all signatures and unpaid checks.
    /// The replay key comes from the same nonce domain as the legacy attempt.
    fn check_split_proofs(
        &self,
        st: &StateTransition,
        id: [u8; 32],
        pending: Option<SignedBundles>,
        level: CheckTxLevel,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        let verifier = &self.check_tx_proof_verifier;
        let key = st.shielded_proof_identity_nonce_admission_key();
        if matches!(level, CheckTxLevel::Recheck) {
            // Tenderdash rechecks mempool pairs. Skipping Halo 2 here cannot
            // establish a new proof result, even after eviction or an upgrade.
            if let Some(key) = key {
                verifier.renew_verified_split(
                    key.cache_key(),
                    key.nonce(),
                    id,
                    platform_version.protocol_version,
                );
            }
            return Ok(SimpleConsensusValidationResult::new());
        }
        let count = st.shielded_proof_action_count();
        let permit = if let Some(key) = key {
            let committed = match key {
                ShieldedProofAdmissionKey::Identity { identity_id, .. } => self
                    .drive
                    .fetch_identity_nonce(identity_id, true, None, platform_version)?,
                ShieldedProofAdmissionKey::IdentityContract {
                    identity_id,
                    contract_id,
                    ..
                } => self.drive.fetch_identity_contract_nonce(
                    identity_id,
                    contract_id,
                    true,
                    None,
                    platform_version,
                )?,
            };
            match verifier
                .try_acquire_split_identity_nonce(
                    key.cache_key(),
                    committed,
                    key.nonce(),
                    id,
                    pending.as_ref().map(|_| count),
                    platform_version.protocol_version,
                )
                .map_err(|refusal| Error::Execution(refusal.into()))?
            {
                IdentityProofVerification::Cached => {
                    return Ok(SimpleConsensusValidationResult::new())
                }
                IdentityProofVerification::Required(permit) => permit,
            }
        } else if pending.is_some() {
            verifier
                .try_acquire(count)
                .ok_or(ExecutionError::CheckTxProofVerificationBusy)?
        } else {
            return Ok(SimpleConsensusValidationResult::new());
        };
        if let Some(bundles) = pending {
            if let Err(error) = bundles.verify_proofs() {
                return Ok(SplitAuthorizationOutcome::InvalidBundle(error).validation_result());
            }
        }
        permit.mark_verified();
        Ok(SimpleConsensusValidationResult::new())
    }
}
