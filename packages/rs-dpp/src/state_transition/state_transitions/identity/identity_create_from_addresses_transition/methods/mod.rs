mod v0;

#[cfg(feature = "state-transition-signing")]
use std::collections::BTreeMap;
pub use v0::*;

#[cfg(feature = "state-transition-signing")]
use crate::address_funds::AddressFundsFeeStrategy;
#[cfg(feature = "state-transition-signing")]
use crate::address_funds::PlatformAddress;
#[cfg(feature = "state-transition-signing")]
use crate::fee::Credits;
#[cfg(feature = "state-transition-signing")]
use crate::identity::accessors::IdentityGettersV0;
#[cfg(feature = "state-transition-signing")]
use crate::identity::signer::Signer;
#[cfg(feature = "state-transition-signing")]
use crate::identity::Identity;
#[cfg(feature = "state-transition-signing")]
use crate::identity::IdentityPublicKey;
#[cfg(feature = "state-transition-signing")]
use crate::prelude::AddressNonce;
#[cfg(feature = "state-transition-signing")]
use crate::prelude::UserFeeIncrease;
#[cfg(feature = "state-transition-signing")]
use crate::state_transition::identity_create_from_addresses_transition::v0::IdentityCreateFromAddressesTransitionV0;
use crate::state_transition::identity_create_from_addresses_transition::IdentityCreateFromAddressesTransition;
#[cfg(feature = "state-transition-signing")]
use crate::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
#[cfg(feature = "state-transition-signing")]
use crate::state_transition::StateTransition;
use crate::state_transition::StateTransitionType;
#[cfg(feature = "state-transition-signing")]
use crate::version::PlatformVersion;
#[cfg(feature = "state-transition-signing")]
use crate::ProtocolError;

impl IdentityCreateFromAddressesTransitionMethodsV0 for IdentityCreateFromAddressesTransition {
    #[cfg(feature = "state-transition-signing")]
    async fn try_from_inputs_with_signer<
        S: Signer<IdentityPublicKey>,
        WS: Signer<PlatformAddress>,
    >(
        identity: &Identity,
        inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        output: Option<(PlatformAddress, Credits)>,
        fee_strategy: AddressFundsFeeStrategy,
        identity_public_key_signer: &S,
        address_signer: &WS,
        user_fee_increase: UserFeeIncrease,
        platform_version: &PlatformVersion,
    ) -> Result<StateTransition, ProtocolError> {
        match platform_version
            .dpp
            .state_transition_conversion_versions
            .inputs_to_identity_create_from_addresses_transition_with_signer
        {
            0 => Ok(IdentityCreateFromAddressesTransitionV0::try_from_inputs_with_signer(
                identity,
                inputs,
                output,
                fee_strategy,
                identity_public_key_signer,
                address_signer,
                user_fee_increase,
                platform_version,
            )
            .await?),
            1 => {
                IdentityPublicKeyInCreation::refuse_disabled_keys(identity.public_keys().values())?;
                Ok(
                    IdentityCreateFromAddressesTransitionV0::try_from_inputs_with_signer(
                        identity,
                        inputs,
                        output,
                        fee_strategy,
                        identity_public_key_signer,
                        address_signer,
                        user_fee_increase,
                        platform_version,
                    )
                    .await?,
                )
            }
            v => Err(ProtocolError::UnknownVersionError(format!(
                "Unknown IdentityCreateFromAddressesTransition version for try_from_inputs_with_signer {v}"
            ))),
        }
    }

    fn get_type() -> StateTransitionType {
        StateTransitionType::IdentityCreateFromAddresses
    }
}
