use super::address_inputs::AddressInputs;
use super::broadcast::BroadcastStateTransition;
use super::put_settings::PutSettings;
use super::validation::PlaceholderSigner;
use crate::{Error, Sdk};
use dpp::address_funds::{AddressFundsFeeStrategy, PlatformAddress};
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::prelude::AddressNonce;
use dpp::shielded::OrchardBundleParams;
use dpp::state_transition::shield_transition::methods::ShieldTransitionMethodsV0;
use dpp::state_transition::shield_transition::ShieldTransition;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use std::collections::BTreeMap;

/// Helper trait to shield platform credits into the shielded pool.
#[async_trait::async_trait]
pub trait ShieldFunds<S: Signer<PlatformAddress>> {
    /// Shield funds from platform addresses into the shielded pool.
    /// Address nonces are fetched automatically.
    async fn shield_funds(
        &self,
        inputs: BTreeMap<PlatformAddress, Credits>,
        bundle: OrchardBundleParams,
        amount: u64,
        fee_strategy: AddressFundsFeeStrategy,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(), Error>;

    /// Shield funds with explicitly provided address nonces.
    async fn shield_funds_with_nonce(
        &self,
        inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        bundle: OrchardBundleParams,
        amount: u64,
        fee_strategy: AddressFundsFeeStrategy,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(), Error>;
}

#[async_trait::async_trait]
impl<S: Signer<PlatformAddress>> ShieldFunds<S> for Sdk {
    async fn shield_funds(
        &self,
        inputs: BTreeMap<PlatformAddress, Credits>,
        bundle: OrchardBundleParams,
        amount: u64,
        fee_strategy: AddressFundsFeeStrategy,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(), Error> {
        shield(
            self,
            AddressInputs::Fetch(inputs),
            bundle,
            amount,
            fee_strategy,
            signer,
            settings,
        )
        .await
    }

    async fn shield_funds_with_nonce(
        &self,
        inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        bundle: OrchardBundleParams,
        amount: u64,
        fee_strategy: AddressFundsFeeStrategy,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(), Error> {
        shield(
            self,
            AddressInputs::Provided(inputs),
            bundle,
            amount,
            fee_strategy,
            signer,
            settings,
        )
        .await
    }
}

async fn shield(
    sdk: &Sdk,
    inputs: AddressInputs,
    bundle: OrchardBundleParams,
    amount: u64,
    fee_strategy: AddressFundsFeeStrategy,
    signer: &impl Signer<PlatformAddress>,
    settings: Option<PutSettings>,
) -> Result<(), Error> {
    let placeholder = PlaceholderSigner(signer);
    sdk.ensure_valid_before_signing(
        settings,
        |version| {
            build(
                inputs.for_validation(),
                bundle.clone(),
                amount,
                fee_strategy.clone(),
                &placeholder,
                settings,
                version,
            )
        },
        sdk.version(),
    )
    .await?;
    let inputs = inputs.resolve(sdk).await?;

    let state_transition = build(
        inputs,
        bundle,
        amount,
        fee_strategy,
        signer,
        settings,
        sdk.version(),
    )
    .await?;
    sdk.ensure_valid_state_transition(&state_transition, settings)
        .await?;

    state_transition.broadcast(sdk, settings).await?;
    Ok(())
}

async fn build(
    inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
    bundle: OrchardBundleParams,
    amount: u64,
    fee_strategy: AddressFundsFeeStrategy,
    signer: &impl Signer<PlatformAddress>,
    settings: Option<PutSettings>,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, Error> {
    let user_fee_increase = settings
        .and_then(|s| s.user_fee_increase)
        .unwrap_or_default();
    Ok(ShieldTransition::try_from_bundle_with_signer(
        inputs,
        bundle.actions,
        amount,
        bundle.anchor,
        bundle.proof,
        bundle.binding_signature,
        fee_strategy,
        signer,
        user_fee_increase,
        platform_version,
    )
    .await?)
}
