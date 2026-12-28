use super::{v0, CheckTxExecutionEvent, CheckTxLevel};
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::authorization::IdentitySignatureAuthorization;
use crate::execution::validation::state_transition::processor::identity_based_signature::StateTransitionIdentityBasedSignatureValidationV0;
use crate::execution::validation::state_transition::processor::v1::validate_identity_signed_state_transition;
use crate::platform_types::check_tx_proof_verifier::CheckTxProofVerifier;
use crate::platform_types::platform::PlatformRef;
use crate::rpc::core::CoreRPCLike;
use dpp::fee::archive_fee::ArchiveBytes;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::ConsensusValidationResult;
use dpp::state_transition::StateTransition;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::DefaultForPlatformVersion;
use dpp::version::PlatformVersion;

/// Tenderdash rechecks the same legacy bytes it admitted, including the
/// signature. Key material under an existing id is immutable. Only that
/// signature check can be reused, never eligibility or the remaining budget.
struct AdmittedLegacySignature;

impl IdentitySignatureAuthorization for AdmittedLegacySignature {
    fn authorize_identity_signature(
        &self,
        _transition: &StateTransition,
        _key: &IdentityPublicKey,
        _platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        Ok(SimpleConsensusValidationResult::new())
    }
}

#[inline(always)]
pub(super) fn state_transition_to_execution_event_for_check_tx_v1<'a, C: CoreRPCLike>(
    platform: &'a PlatformRef<C>,
    transition: &StateTransition,
    archive_bytes: ArchiveBytes,
    level: CheckTxLevel,
    verifier: &CheckTxProofVerifier,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<Option<CheckTxExecutionEvent<'a>>>, Error> {
    let mut context =
        StateTransitionExecutionContext::default_for_platform_version(platform_version)?;
    context.set_archive_bytes(archive_bytes);
    let signer = if matches!(level, CheckTxLevel::Recheck)
        && transition.validates_signature_based_on_identity_info()
    {
        let checked = validate_identity_signed_state_transition(
            transition,
            &AdmittedLegacySignature,
            // Only a transition in the legacy form is rechecked here
            None,
            platform.drive,
            None,
            &mut context,
            platform_version,
        )?;
        if !checked.is_valid() {
            return Ok(ConsensusValidationResult::new_with_errors(checked.errors));
        }
        Some(checked.into_data()?)
    } else {
        None
    };
    v0::legacy_event(
        platform,
        transition,
        level,
        verifier,
        signer,
        context,
        platform_version,
    )
}
