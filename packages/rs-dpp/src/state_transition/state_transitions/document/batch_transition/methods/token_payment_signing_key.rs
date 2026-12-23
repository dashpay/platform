use crate::identity::IdentityPublicKey;
use crate::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use crate::state_transition::batch_transition::batched_transition::document_transition::DocumentTransitionV0Methods;
use crate::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use crate::state_transition::batch_transition::document_base_transition::v1::v1_methods::DocumentBaseTransitionV1Methods;
use crate::state_transition::batch_transition::BatchTransition;
use crate::state_transition::StateTransitionSigningOptions;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

impl BatchTransition {
    /// Checks that `identity_public_key` may sign the token payments of the batch's document
    /// transitions (`TokenPaymentInfo::verify_signing_key`).
    ///
    /// The constructors make this check themselves. Whoever picks a key for a batch that is
    /// already built asks here first: `StateTransition::sign_external` is given no protocol
    /// version, so it leaves this rule to its caller.
    pub fn verify_token_payment_signing_key(
        &self,
        identity_public_key: &IdentityPublicKey,
        options: StateTransitionSigningOptions,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        for transition in self.transitions_iter() {
            let BatchedTransitionRef::Document(document) = transition else {
                continue;
            };
            if let Some(payment) = document.base().token_payment_info_ref() {
                payment.verify_signing_key(
                    document.data_contract_id(),
                    identity_public_key,
                    options,
                    platform_version,
                )?;
            }
        }
        Ok(())
    }
}
