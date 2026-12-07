mod v0;

#[cfg(feature = "state-transition-signing")]
use std::collections::BTreeMap;
pub use v0::*;

#[cfg(feature = "state-transition-signing")]
use crate::address_funds::{AddressFundsFeeStrategy, AddressWitness, PlatformAddress};
#[cfg(feature = "state-transition-signing")]
use crate::fee::Credits;
#[cfg(feature = "state-transition-signing")]
use crate::identity::signer::Signer;
use crate::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
#[cfg(feature = "state-transition-signing")]
use crate::{
    prelude::{AddressNonce, UserFeeIncrease},
    state_transition::{
        address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0, StateTransition,
    },
    ProtocolError,
};
#[cfg(feature = "state-transition-signing")]
use platform_version::version::PlatformVersion;

#[cfg(feature = "state-transition-signing")]
impl AddressFundsTransferTransition {
    /// The transition [`Self::try_from_inputs_with_signer`] builds for the same inputs, outputs
    /// and fee strategy at `platform_version`, in the same format, with `input_witnesses` in
    /// place of the witnesses a signer would make.
    ///
    /// For working out how large a transfer will be before it is signed, with witnesses of the
    /// sizes the signed ones will have (`AddressWitness::unsigned_placeholder`). The result is
    /// not a signed transition.
    pub fn from_inputs_with_witnesses(
        inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        outputs: BTreeMap<PlatformAddress, Credits>,
        fee_strategy: AddressFundsFeeStrategy,
        input_witnesses: Vec<AddressWitness>,
        user_fee_increase: UserFeeIncrease,
        platform_version: &PlatformVersion,
    ) -> Result<StateTransition, ProtocolError> {
        match platform_version
            .dpp
            .state_transition_conversion_versions
            .address_funds_to_address_funds_transfer_transition
        {
            0 => Ok(AddressFundsTransferTransitionV0 {
                inputs,
                outputs,
                fee_strategy,
                user_fee_increase,
                input_witnesses,
            }
            .into()),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "AddressFundsTransferTransition::from_inputs_with_witnesses".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }
}

impl AddressFundsTransferTransitionMethodsV0 for AddressFundsTransferTransition {
    #[cfg(feature = "state-transition-signing")]
    async fn try_from_inputs_with_signer<S: Signer<PlatformAddress>>(
        inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        outputs: BTreeMap<PlatformAddress, Credits>,
        fee_strategy: AddressFundsFeeStrategy,
        signer: &S,
        user_fee_increase: UserFeeIncrease,
        platform_version: &PlatformVersion,
    ) -> Result<StateTransition, ProtocolError> {
        match platform_version
            .dpp
            .state_transition_conversion_versions
            .address_funds_to_address_funds_transfer_transition
        {
            0 => Ok(
                AddressFundsTransferTransitionV0::try_from_inputs_with_signer::<S>(
                    inputs,
                    outputs,
                    fee_strategy,
                    signer,
                    user_fee_increase,
                    platform_version,
                )
                .await?,
            ),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "AddressFundsTransferTransition::try_from_inputs_with_signer".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }
}
