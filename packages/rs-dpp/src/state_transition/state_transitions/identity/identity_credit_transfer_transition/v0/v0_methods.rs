#[cfg(feature = "state-transition-signing")]
use crate::{
    identity::{
        accessors::IdentityGettersV0,
        identity_public_key::accessors::v0::IdentityPublicKeyGettersV0, signer::Signer, Identity,
        IdentityPublicKey, KeyType, Purpose, SecurityLevel,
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
        _platform_version: &PlatformVersion,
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
    pub fn prepare_transfer<'a, S: Signer<IdentityPublicKey>>(
        identity: &'a Identity,
        to_identity_with_identifier: Identifier,
        amount: u64,
        user_fee_increase: UserFeeIncrease,
        signer: &S,
        signing_withdrawal_key_to_use: Option<&'a IdentityPublicKey>,
        nonce: IdentityNonce,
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

        let identity_public_key = match signing_withdrawal_key_to_use {
            Some(key) => {
                if signer.can_sign_with(key) {
                    key
                } else {
                    tracing::error!(
                        key_id = key.id(),
                        "specified transfer key cannot be used for signing"
                    );
                    return Err(
                        ProtocolError::DesiredKeyWithTypePurposeSecurityLevelMissing(
                            "specified transfer public key cannot be used for signing".to_string(),
                        ),
                    );
                }
            }
            None => {
                // Disabled keys are never offered: Platform refuses a transfer signed with one
                // at every protocol version (`PublicKeyIsDisabledError`), and `sign_external`
                // refuses one before the signer is asked.
                let key_result = identity.get_first_public_key_matching(
                    Purpose::TRANSFER,
                    SecurityLevel::full_range().into(),
                    KeyType::all_key_types().into(),
                    false,
                );

                key_result.ok_or_else(|| {
                    tracing::error!(
                        identity_id = %identity.id(),
                        total_keys = identity.public_keys().len(),
                        "no transfer public key found in identity"
                    );
                    for (key_id, key) in identity.public_keys() {
                        tracing::debug!(key_id, purpose = ?key.purpose(), "available key");
                    }
                    ProtocolError::DesiredKeyWithTypePurposeSecurityLevelMissing(
                        "no transfer public key".to_string(),
                    )
                })?
            }
        };

        Ok((transition, identity_public_key))
    }
}
