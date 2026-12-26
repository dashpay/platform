#[cfg(feature = "state-transition-signing")]
use crate::{
    consensus::ConsensusError,
    identity::{
        accessors::IdentityGettersV0, core_script::CoreScript,
        identity_public_key::accessors::v0::IdentityPublicKeyGettersV0, signer::Signer, Identity,
        IdentityPublicKey, Purpose,
    },
    prelude::{IdentityNonce, UserFeeIncrease},
    state_transition::{
        identity_credit_withdrawal_transition::methods::PreferredKeyPurposeForSigningWithdrawal,
        GetDataContractSecurityLevelRequirementFn, StateTransition,
    },
    withdrawal::Pooling,
    ProtocolError,
};

#[cfg(feature = "state-transition-signing")]
use platform_version::version::{FeatureVersion, PlatformVersion};

use crate::state_transition::identity_credit_withdrawal_transition::methods::IdentityCreditWithdrawalTransitionMethodsV0;
#[cfg(feature = "state-transition-signing")]
use crate::state_transition::identity_credit_withdrawal_transition::methods::{
    check_withdrawal_output_script_kind, validate_withdrawal_output_script,
};
use crate::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
#[cfg(feature = "state-transition-signing")]
use crate::state_transition::state_transitions::identity::credit_signing_key::can_sign_credit_transition;

impl IdentityCreditWithdrawalTransitionMethodsV0 for IdentityCreditWithdrawalTransitionV1 {
    #[cfg(feature = "state-transition-signing")]
    async fn try_from_identity<S: Signer<IdentityPublicKey>>(
        identity: &Identity,
        output_script: Option<CoreScript>,
        amount: u64,
        pooling: Pooling,
        core_fee_per_byte: u32,
        user_fee_increase: UserFeeIncrease,
        signer: S,
        signing_withdrawal_key_to_use: Option<&IdentityPublicKey>,
        preferred_key_purpose_for_signing_withdrawal: PreferredKeyPurposeForSigningWithdrawal,
        nonce: IdentityNonce,
        platform_version: &PlatformVersion,
        _version: Option<FeatureVersion>,
    ) -> Result<StateTransition, ProtocolError> {
        if let Some(output_script) = &output_script {
            check_withdrawal_output_script_kind(output_script).map_err(ConsensusError::from)?;
        }
        let identity_public_key = match signing_withdrawal_key_to_use {
            Some(key) => {
                if signer.can_sign_with(key) {
                    key
                } else {
                    return Err(
                        ProtocolError::DesiredKeyWithTypePurposeSecurityLevelMissing(
                            "specified withdrawal public key cannot be used for signing"
                                .to_string(),
                        ),
                    );
                }
            }
            None => {
                let can_sign = |key: &IdentityPublicKey| {
                    can_sign_credit_transition(key, &signer, platform_version)
                };
                let owner_key = || {
                    identity.public_keys().values().find(|key| {
                        key.purpose() == Purpose::OWNER
                            && can_sign(key)
                            && validate_withdrawal_output_script(key, output_script.as_ref())
                                .is_ok()
                    })
                };
                let transfer_key = || {
                    identity
                        .public_keys()
                        .values()
                        .find(|key| key.purpose() == Purpose::TRANSFER && can_sign(key))
                };
                let key = match preferred_key_purpose_for_signing_withdrawal {
                    PreferredKeyPurposeForSigningWithdrawal::OwnerPreferred => {
                        owner_key().or_else(transfer_key)
                    }
                    PreferredKeyPurposeForSigningWithdrawal::TransferPreferred
                    | PreferredKeyPurposeForSigningWithdrawal::Any => {
                        transfer_key().or_else(owner_key)
                    }
                    PreferredKeyPurposeForSigningWithdrawal::OwnerOnly => owner_key(),
                    PreferredKeyPurposeForSigningWithdrawal::TransferOnly => transfer_key(),
                };

                key.ok_or_else(|| {
                    ProtocolError::DesiredKeyWithTypePurposeSecurityLevelMissing(
                        "no withdrawal public key the signer can sign with".to_string(),
                    )
                })?
            }
        };

        let mut transition: StateTransition = IdentityCreditWithdrawalTransitionV1 {
            identity_id: identity.id(),
            amount,
            core_fee_per_byte,
            pooling,
            output_script,
            nonce,
            user_fee_increase,
            signature_public_key_id: 0,
            signature: Default::default(),
        }
        .into();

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
