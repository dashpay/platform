use crate::consensus::signature::{
    ContractBoundedKeyOutOfBoundsError, InvalidSignaturePublicKeySecurityLevelError,
};
use crate::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use crate::identity::identity_public_key::contract_bounds::BatchedTransitionBoundsCheck;
use crate::identity::{IdentityPublicKey, Purpose, SecurityLevel};
use crate::state_transition::StateTransitionSigningOptions;
use crate::tokens::token_payment_info::TokenPaymentInfo;
use crate::ProtocolError;
use platform_value::Identifier;

impl TokenPaymentInfo {
    /// Paying in another contract's token moves that token from the signer to the owner of the
    /// document's contract, so the key is held to what a transfer of it asks: the `CRITICAL`
    /// security level, and the token inside the key's contract bounds.
    pub(super) fn verify_signing_key_v0(
        &self,
        data_contract_id: Identifier,
        identity_public_key: &IdentityPublicKey,
        options: StateTransitionSigningOptions,
    ) -> Result<(), ProtocolError> {
        let Some((contract_id, token_contract_position)) =
            self.external_token_payment(data_contract_id)
        else {
            return Ok(());
        };
        let security_level = identity_public_key.security_level();
        if !options.allow_signing_with_any_security_level
            && !security_level.stronger_or_equal_security_than(SecurityLevel::CRITICAL)
        {
            return Err(ProtocolError::InvalidSignaturePublicKeySecurityLevelError(
                InvalidSignaturePublicKeySecurityLevelError::new(
                    security_level,
                    vec![SecurityLevel::CRITICAL],
                ),
            ));
        }
        let denied = identity_public_key
            .contract_bounds()
            .filter(|_| identity_public_key.purpose() == Purpose::AUTHENTICATION)
            .is_some_and(|bounds| {
                bounds.check_token_operation(contract_id, token_contract_position)
                    == BatchedTransitionBoundsCheck::Denied
            });
        if denied {
            return Err(ProtocolError::ConsensusError(Box::new(
                ContractBoundedKeyOutOfBoundsError::new(identity_public_key.id()).into(),
            )));
        }
        Ok(())
    }
}
