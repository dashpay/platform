#[cfg(feature = "state-transition-signing")]
use crate::{
    identity::{
        accessors::IdentityGettersV0, signer::Signer, Identity, IdentityPublicKey, SecurityLevel,
    },
    prelude::{IdentityNonce, UserFeeIncrease},
    state_transition::StateTransition,
    ProtocolError,
};
#[cfg(feature = "state-transition-signing")]
use platform_value::Identifier;

use crate::state_transition::identity_credit_transfer_transition::methods::IdentityCreditTransferTransitionMethodsV0;
use crate::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
#[cfg(feature = "state-transition-signing")]
use crate::state_transition::state_transitions::identity::credit_signing_key::transfer_signing_key;
#[cfg(feature = "state-transition-signing")]
use crate::state_transition::GetDataContractSecurityLevelRequirementFn;
#[cfg(feature = "state-transition-signing")]
use platform_version::version::{FeatureVersion, PlatformVersion};

impl IdentityCreditTransferTransitionMethodsV0 for IdentityCreditTransferTransitionV0 {
    #[cfg(feature = "state-transition-signing")]
    async fn try_from_identity<S: Signer<IdentityPublicKey>>(
        identity: &Identity,
        to_identity_with_identifier: Identifier,
        amount: u64,
        user_fee_increase: UserFeeIncrease,
        signer: S,
        signing_withdrawal_key_to_use: Option<&IdentityPublicKey>,
        nonce: IdentityNonce,
        platform_version: &PlatformVersion,
        _version: Option<FeatureVersion>,
    ) -> Result<StateTransition, ProtocolError> {
        let (mut transition, identity_public_key) = Self::prepare_transfer(
            identity,
            to_identity_with_identifier,
            amount,
            user_fee_increase,
            &signer,
            signing_withdrawal_key_to_use,
            nonce,
            platform_version,
        )?;

        transition
            .sign_external(
                identity_public_key,
                &signer,
                None::<GetDataContractSecurityLevelRequirementFn>,
            )
            .await?;

        Ok(transition)
    }
}

#[cfg(feature = "state-transition-signing")]
impl IdentityCreditTransferTransitionV0 {
    /// Construct the transfer and select its key before choosing the signature
    /// preimage. Both wire forms use the same key selection and nonce.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_transfer<'a, S: Signer<IdentityPublicKey>>(
        identity: &'a Identity,
        to_identity_with_identifier: Identifier,
        amount: u64,
        user_fee_increase: UserFeeIncrease,
        signer: &S,
        signing_withdrawal_key_to_use: Option<&'a IdentityPublicKey>,
        nonce: IdentityNonce,
        platform_version: &PlatformVersion,
    ) -> Result<(StateTransition, &'a IdentityPublicKey), ProtocolError> {
        let transition: StateTransition = IdentityCreditTransferTransitionV0 {
            identity_id: identity.id(),
            recipient_id: to_identity_with_identifier,
            amount,
            nonce,
            user_fee_increase,
            signature_public_key_id: 0,
            signature: Default::default(),
        }
        .into();

        let identity_public_key = transfer_signing_key(
            identity,
            signer,
            signing_withdrawal_key_to_use,
            &SecurityLevel::full_range(),
            platform_version,
        )?;

        Ok((transition, identity_public_key))
    }
}
