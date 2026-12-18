use crate::execution::types::execution_operation::signature_verification_operation::SignatureVerificationOperation;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use dpp::serialization::PlatformMessageSignable;
use dpp::state_transition::identity_create_from_addresses_transition::accessors::IdentityCreateFromAddressesTransitionAccessorsV0;
use dpp::state_transition::identity_create_from_addresses_transition::IdentityCreateFromAddressesTransition;
use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Getters;
use dpp::validation::SimpleConsensusValidationResult;

pub(crate) trait IdentityCreateFromAddressesStateTransitionSignaturesValidationV0 {
    fn validate_identity_create_from_addresses_state_transition_signatures_v0(
        &self,
        signable_bytes: Vec<u8>,
        execution_context: &mut StateTransitionExecutionContext,
    ) -> SimpleConsensusValidationResult;
}

impl IdentityCreateFromAddressesStateTransitionSignaturesValidationV0
    for IdentityCreateFromAddressesTransition
{
    fn validate_identity_create_from_addresses_state_transition_signatures_v0(
        &self,
        signable_bytes: Vec<u8>,
        execution_context: &mut StateTransitionExecutionContext,
    ) -> SimpleConsensusValidationResult {
        for key in self.public_keys().iter() {
            let result = signable_bytes.as_slice().verify_signature(
                key.key_type(),
                key.data().as_slice(),
                key.signature().as_slice(),
            );
            // In place: the proof of possession of an added key. It costs what a signature
            // check of the key type costs for every key type that exists before protocol
            // version 16, so nothing changes there.
            execution_context.add_operation(ValidationOperation::SignatureVerification(
                SignatureVerificationOperation::for_proof_of_possession(key.key_type()),
            ));
            if !result.is_valid() {
                return result;
            }
        }

        SimpleConsensusValidationResult::new()
    }
}
