use super::TransitionForm;
use crate::error::Error;
use dpp::serialization::PlatformMessageSignable;
use dpp::state_transition::identity_create_from_addresses_transition::accessors::IdentityCreateFromAddressesTransitionAccessorsV0;
use dpp::state_transition::identity_create_transition::accessors::IdentityCreateTransitionAccessorsV0;
use dpp::state_transition::identity_update_transition::accessors::IdentityUpdateTransitionAccessorsV0;
use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Getters;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::state_transition::StateTransition;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use std::borrow::Cow;

/// The proof message and its form travel together because only the split
/// form requires proof verification before a paid refusal.
pub struct ProofOfPossessionMessage<'a> {
    pub(crate) form: TransitionForm,
    pub(crate) bytes: Cow<'a, [u8]>,
}

impl From<Vec<u8>> for ProofOfPossessionMessage<'_> {
    fn from(bytes: Vec<u8>) -> Self {
        Self {
            form: TransitionForm::Legacy,
            bytes: Cow::Owned(bytes),
        }
    }
}

/// Verifies the proofs of possession of the keys a state transition adds to an identity.
pub trait ProofOfPossessionAuthorization {
    /// Valid, or the refusal without a fee of the first of `added_keys` whose proof of
    /// possession does not verify: a signature over `signable_bytes` made with the key, or no
    /// signature for a key of a type that is added without one. `added_keys` are the keys the
    /// transition execution reads adds, in its order, and `signable_bytes` its signable bytes,
    /// so a proof authorizes adding that key in that transition and nothing else.
    fn authorize_proofs_of_possession(
        &self,
        added_keys: &[IdentityPublicKeyInCreation],
        signable_bytes: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

impl ProofOfPossessionAuthorization for StateTransition {
    /// The legacy form carries the proofs, one in each key it adds. Each is verified with the
    /// key at its position in `added_keys`, as generation 0 of the verification of the proofs
    /// of the kind verifies them, in order and with its errors, so for the transition they were
    /// taken from this is that verification. A position the transition has no key at, and every
    /// position of a transition of another kind, has no proof.
    fn authorize_proofs_of_possession(
        &self,
        added_keys: &[IdentityPublicKeyInCreation],
        signable_bytes: &[u8],
        _platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        let keys_with_proofs = match self {
            StateTransition::IdentityCreate(transition) => transition.public_keys(),
            StateTransition::IdentityUpdate(transition) => transition.public_keys_to_add(),
            StateTransition::IdentityCreateFromAddresses(transition) => transition.public_keys(),
            _ => &[],
        };
        for (position, key) in added_keys.iter().enumerate() {
            let proof = keys_with_proofs
                .get(position)
                .map_or(&[][..], |key_with_proof| {
                    key_with_proof.signature().as_slice()
                });
            let result =
                signable_bytes.verify_signature(key.key_type(), key.data().as_slice(), proof);
            if !result.is_valid() {
                return Ok(result);
            }
        }
        Ok(SimpleConsensusValidationResult::new())
    }
}
