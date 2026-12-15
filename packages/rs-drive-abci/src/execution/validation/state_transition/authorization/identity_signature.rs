use crate::error::Error;
use crate::execution::validation::state_transition::authorization::shielded_bundle::put_back_shielded_witness;
use crate::execution::validation::state_transition::common::validate_state_transition_identity_signed::v0::convert_to_consensus_signature_error;
use dpp::consensus::signature::InvalidStateTransitionSignatureError;
use dpp::identity::IdentityPublicKey;
use dpp::native_bls::NativeBlsModule;
use dpp::state_transition::StateTransition;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;

/// Verifies the signature of an identity-signed state transition.
pub trait IdentitySignatureAuthorization {
    /// Valid, or the refusal without a fee of a signature that does not verify over the
    /// signable bytes of `transition`, the transition execution reads, with `signing_key`, the
    /// identity key execution read from the state for the key id `transition` names. The
    /// signature authorizes `transition` and nothing else: one made over other bytes is
    /// refused, whatever key made it.
    fn authorize_identity_signature(
        &self,
        transition: &StateTransition,
        signing_key: &IdentityPublicKey,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

impl IdentitySignatureAuthorization for StateTransition {
    /// The legacy form carries the signature. It is verified over `transition` with the
    /// signature put back, and the witness of the shielded bundle of a shield from identity or a batch,
    /// which the signature covers, so for the transition it was taken from this is the check
    /// generations 0 to 2 of the identity-signed check make, with their errors. A transition
    /// that carries no identity signature authorizes nothing, and a bundle witness of another
    /// shape than the bundle of `transition` authorizes nothing either.
    fn authorize_identity_signature(
        &self,
        transition: &StateTransition,
        signing_key: &IdentityPublicKey,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        let mut signed_transition = transition.clone();
        if !put_back_shielded_witness(self, &mut signed_transition) {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                InvalidStateTransitionSignatureError::new(
                    "the shielded bundle witness does not match the transition".to_string(),
                )
                .into(),
            ));
        }
        signed_transition.set_signature(self.signature().cloned().unwrap_or_default());
        match signed_transition.verify_identity_signed_signature(
            signing_key,
            &NativeBlsModule,
            platform_version,
        ) {
            Ok(()) => Ok(SimpleConsensusValidationResult::new()),
            Err(error) => Ok(SimpleConsensusValidationResult::new_with_error(
                convert_to_consensus_signature_error(error)?,
            )),
        }
    }
}
