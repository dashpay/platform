#[cfg(feature = "state-transition-signing")]
use crate::{
    identity::{
        accessors::IdentityGettersV0, core_script::CoreScript, signer::Signer, Identity,
        IdentityPublicKey, KeyType, Purpose, SecurityLevel,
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

#[cfg(feature = "state-transition-signing")]
use crate::state_transition::identity_credit_withdrawal_transition::methods::validate_withdrawal_output_script;
use crate::state_transition::identity_credit_withdrawal_transition::methods::IdentityCreditWithdrawalTransitionMethodsV0;
use crate::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;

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
        _platform_version: &PlatformVersion,
        _version: Option<FeatureVersion>,
    ) -> Result<StateTransition, ProtocolError> {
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
                // Disabled keys are never offered: Platform refuses a withdrawal signed with
                // one at every protocol version (`PublicKeyIsDisabledError`), and
                // `sign_external` refuses one before the signer is asked. Nor is an OWNER key
                // offered for a withdrawal to a chosen address, which Platform refuses it for
                // (`validate_withdrawal_output_script`).
                let owner_key = || {
                    identity
                        .get_first_public_key_matching(
                            Purpose::OWNER,
                            SecurityLevel::full_range().into(),
                            KeyType::all_key_types().into(),
                            false,
                        )
                        .filter(|key| {
                            validate_withdrawal_output_script(key, output_script.as_ref()).is_ok()
                        })
                };
                let mut key: Option<&IdentityPublicKey>;

                match preferred_key_purpose_for_signing_withdrawal {
                    PreferredKeyPurposeForSigningWithdrawal::OwnerPreferred => {
                        key = owner_key();

                        if key.is_none() || !signer.can_sign_with(key.unwrap()) {
                            key = identity.get_first_public_key_matching(
                                Purpose::TRANSFER,
                                SecurityLevel::full_range().into(),
                                KeyType::all_key_types().into(),
                                false,
                            );
                        }
                    }
                    PreferredKeyPurposeForSigningWithdrawal::TransferPreferred
                    | PreferredKeyPurposeForSigningWithdrawal::Any => {
                        key = identity.get_first_public_key_matching(
                            Purpose::TRANSFER,
                            SecurityLevel::full_range().into(),
                            KeyType::all_key_types().into(),
                            false,
                        );

                        if key.is_none() || !signer.can_sign_with(key.unwrap()) {
                            key = owner_key();
                        }
                    }
                    PreferredKeyPurposeForSigningWithdrawal::OwnerOnly => {
                        key = owner_key();
                    }
                    PreferredKeyPurposeForSigningWithdrawal::TransferOnly => {
                        key = identity.get_first_public_key_matching(
                            Purpose::TRANSFER,
                            SecurityLevel::full_range().into(),
                            KeyType::all_key_types().into(),
                            false,
                        );
                    }
                }

                key.ok_or_else(|| {
                    ProtocolError::DesiredKeyWithTypePurposeSecurityLevelMissing(
                        "no withdrawal public key".to_string(),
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
