#[cfg(feature = "state-transition-signing")]
use std::collections::BTreeMap;

#[cfg(feature = "state-transition-signing")]
use crate::address_funds::PlatformAddress;
#[cfg(feature = "state-transition-signing")]
use crate::fee::Credits;
#[cfg(feature = "state-transition-signing")]
use crate::{
    identity::{
        accessors::IdentityGettersV0,
        identity_public_key::accessors::v0::IdentityPublicKeyGettersV0, signer::Signer, Identity,
        IdentityPublicKey, SecurityLevel,
    },
    prelude::{IdentityNonce, UserFeeIncrease},
    state_transition::StateTransition,
    ProtocolError,
};

use crate::state_transition::identity_credit_transfer_to_addresses_transition::methods::IdentityCreditTransferToAddressesTransitionMethodsV0;
use crate::state_transition::identity_credit_transfer_to_addresses_transition::v0::IdentityCreditTransferToAddressesTransitionV0;
#[cfg(feature = "state-transition-signing")]
use crate::state_transition::state_transitions::identity::credit_signing_key::transfer_signing_key;
#[cfg(feature = "state-transition-signing")]
use crate::state_transition::GetDataContractSecurityLevelRequirementFn;
#[cfg(feature = "state-transition-signing")]
use platform_version::version::{FeatureVersion, PlatformVersion};

impl IdentityCreditTransferToAddressesTransitionMethodsV0
    for IdentityCreditTransferToAddressesTransitionV0
{
    #[cfg(feature = "state-transition-signing")]
    async fn try_from_identity<S: Signer<IdentityPublicKey>>(
        identity: &Identity,
        to_recipient_addresses: BTreeMap<PlatformAddress, Credits>,
        user_fee_increase: UserFeeIncrease,
        signer: &S,
        signing_withdrawal_key_to_use: Option<&IdentityPublicKey>,
        nonce: IdentityNonce,
        platform_version: &PlatformVersion,
        _version: Option<FeatureVersion>,
    ) -> Result<StateTransition, ProtocolError> {
        tracing::debug!("try_from_identity: Started");
        tracing::debug!(identity_id = %identity.id(), "try_from_identity");
        tracing::debug!(recipient_addresses = ?to_recipient_addresses, has_signing_key = signing_withdrawal_key_to_use.is_some(), "try_from_identity inputs");

        let mut transition: StateTransition = IdentityCreditTransferToAddressesTransitionV0 {
            identity_id: identity.id(),
            recipient_addresses: to_recipient_addresses,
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

        tracing::debug!(
            key_id = identity_public_key.id(),
            "try_from_identity: Found identity public key"
        );
        tracing::debug!("try_from_identity: Calling transition.sign_external");

        match transition
            .sign_external(
                identity_public_key,
                signer,
                None::<GetDataContractSecurityLevelRequirementFn>,
            )
            .await
        {
            Ok(_) => tracing::debug!("try_from_identity: sign_external succeeded"),
            Err(e) => {
                tracing::error!(error = ?e, "try_from_identity: sign_external failed");
                return Err(e);
            }
        }

        tracing::debug!("try_from_identity: Successfully created and signed transition");
        Ok(transition)
    }
}
