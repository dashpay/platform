use crate::error::Error;
use crate::execution::validation::state_transition::common::validate_state_transition_identity_signed::v0::convert_to_consensus_signature_error;
use dpp::identity::IdentityPublicKey;
use dpp::native_bls::NativeBlsModule;
use dpp::state_transition::StateTransition;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;

/// Verifies the signature of an identity-signed state transition.
pub trait IdentitySignatureAuthorization {
    /// Valid, or the refusal without a fee of a signature that does not verify with
    /// `signing_key`, the identity key that execution read from the state for the key id the
    /// transition names.
    fn authorize_identity_signature(
        &self,
        signing_key: &IdentityPublicKey,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

impl IdentitySignatureAuthorization for StateTransition {
    /// The legacy form: verifies the signature the transition carries, refusing it with the
    /// error generations 0 to 2 of the identity-signed check give.
    fn authorize_identity_signature(
        &self,
        signing_key: &IdentityPublicKey,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        match self.verify_identity_signed_signature(signing_key, &NativeBlsModule, platform_version)
        {
            Ok(()) => Ok(SimpleConsensusValidationResult::new()),
            Err(error) => Ok(SimpleConsensusValidationResult::new_with_error(
                convert_to_consensus_signature_error(error)?,
            )),
        }
    }
}
