use crate::state_transition::shield_from_identity_transition::methods::ShieldFromIdentityTransitionMethodsV0;
use crate::state_transition::shield_from_identity_transition::v0::ShieldFromIdentityTransitionV0;
#[cfg(feature = "state-transition-signing")]
use crate::{
    identity::{
        accessors::IdentityGettersV0,
        identity_public_key::accessors::v0::IdentityPublicKeyGettersV0, signer::Signer, Identity,
        IdentityPublicKey, KeyType, Purpose, SecurityLevel,
    },
    prelude::{IdentityNonce, UserFeeIncrease},
    shielded::SerializedAction,
    state_transition::{GetDataContractSecurityLevelRequirementFn, StateTransition},
    ProtocolError,
};
#[cfg(feature = "state-transition-signing")]
use platform_version::version::PlatformVersion;

impl ShieldFromIdentityTransitionMethodsV0 for ShieldFromIdentityTransitionV0 {
    #[cfg(feature = "state-transition-signing")]
    async fn try_from_bundle_with_identity_signer<S: Signer<IdentityPublicKey>>(
        identity: &Identity,
        amount: u64,
        actions: Vec<SerializedAction>,
        anchor: [u8; 32],
        proof: Vec<u8>,
        binding_signature: [u8; 64],
        user_fee_increase: UserFeeIncrease,
        signer: &S,
        signing_transfer_key_to_use: Option<&IdentityPublicKey>,
        nonce: IdentityNonce,
        _platform_version: &PlatformVersion,
    ) -> Result<StateTransition, ProtocolError> {
        let mut transition: StateTransition = ShieldFromIdentityTransitionV0 {
            identity_id: identity.id(),
            amount,
            actions,
            anchor,
            proof,
            binding_signature,
            nonce,
            user_fee_increase,
            signature_public_key_id: 0,
            signature: Default::default(),
        }
        .into();

        let identity_public_key =
            shield_from_identity_signing_key(identity, signer, signing_transfer_key_to_use)?;

        tracing::debug!(
            key_id = identity_public_key.id(),
            "shield from identity: signing with transfer key"
        );

        transition
            .sign_external(
                identity_public_key,
                signer,
                None::<GetDataContractSecurityLevelRequirementFn>,
            )
            .await?;

        Ok(transition)
    }
}

/// The transfer key a shield from `identity` signs with: `signing_transfer_key_to_use` when
/// `signer` can sign with it, or else the identity's first enabled critical transfer key.
#[cfg(feature = "state-transition-signing")]
pub(crate) fn shield_from_identity_signing_key<'a, S: Signer<IdentityPublicKey>>(
    identity: &'a Identity,
    signer: &S,
    signing_transfer_key_to_use: Option<&'a IdentityPublicKey>,
) -> Result<&'a IdentityPublicKey, ProtocolError> {
    match signing_transfer_key_to_use {
        Some(key) if signer.can_sign_with(key) => Ok(key),
        Some(_) => Err(
            ProtocolError::DesiredKeyWithTypePurposeSecurityLevelMissing(
                "specified transfer public key cannot be used for signing".to_string(),
            ),
        ),
        // Only a CRITICAL transfer key can sign this transition (see
        // `identity_signed.rs`), so restrict the automatic lookup to keys
        // `sign_external` will accept instead of failing on the first match. For the same
        // reason a disabled key is never offered: Platform refuses one at every protocol
        // version (`PublicKeyIsDisabledError`).
        None => identity
            .get_first_public_key_matching(
                Purpose::TRANSFER,
                [SecurityLevel::CRITICAL].into(),
                KeyType::all_key_types().into(),
                false,
            )
            .ok_or_else(|| {
                ProtocolError::DesiredKeyWithTypePurposeSecurityLevelMissing(
                    "no transfer public key".to_string(),
                )
            }),
    }
}
