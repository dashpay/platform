use super::address_inputs::{collect_address_infos_from_proof, AddressInputs};
use super::broadcast::{wait_after_broadcast, TypedWaitResult};
use super::broadcast_request::TransitionSubmission;
use super::put_settings::PutSettings;
use super::validation::PlaceholderSigner;
use super::waitable::Waitable;
use crate::{Error, Sdk};
use dapi_grpc::platform::v0::ResponseMetadata;
use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::Identity;
use dpp::prelude::{AddressNonce, Identifier};
use dpp::state_transition::identity_topup_from_addresses_transition::methods::IdentityTopUpFromAddressesTransitionMethodsV0;
use dpp::state_transition::identity_topup_from_addresses_transition::IdentityTopUpFromAddressesTransition;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use drive_proof_verifier::types::AddressInfos;
use std::collections::{BTreeMap, BTreeSet};

/// Helper trait to top up an identity using balances from Platform addresses.
#[async_trait::async_trait]
pub trait TopUpIdentityFromAddresses<S: Signer<PlatformAddress>>: Waitable {
    /// Top up an identity by spending address balances (nonces looked up automatically).
    async fn top_up_from_addresses(
        &self,
        sdk: &Sdk,
        inputs: BTreeMap<PlatformAddress, Credits>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(AddressInfos, Credits, u64), Error>;

    /// Top up identity providing explicit address nonces.
    ///
    /// Drive checks the supplied nonces and balances against its state.
    async fn top_up_from_addresses_with_nonce(
        &self,
        sdk: &Sdk,
        inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(AddressInfos, Credits, u64), Error>;
}

/// Identity top-ups that preserve the full metadata of the balance proof.
#[async_trait::async_trait]
pub trait TopUpIdentityFromAddressesWithMetadata<S: Signer<PlatformAddress>>: Waitable {
    /// Top up with automatically resolved address nonces and return proof metadata.
    async fn top_up_from_addresses_with_metadata(
        &self,
        sdk: &Sdk,
        inputs: BTreeMap<PlatformAddress, Credits>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(AddressInfos, Credits, ResponseMetadata), Error>;

    /// Top up with explicit address nonces and return proof metadata.
    async fn top_up_from_addresses_with_nonce_with_metadata(
        &self,
        sdk: &Sdk,
        inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(AddressInfos, Credits, ResponseMetadata), Error>;
}

#[async_trait::async_trait]
impl<S: Signer<PlatformAddress>> TopUpIdentityFromAddresses<S> for Identity {
    async fn top_up_from_addresses(
        &self,
        sdk: &Sdk,
        inputs: BTreeMap<PlatformAddress, Credits>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(AddressInfos, Credits, u64), Error> {
        self.top_up_from_addresses_with_wait_result(sdk, inputs, signer, settings)
            .await
            .map(|waited| (waited.value.0, waited.value.1, waited.metadata.height))
    }

    async fn top_up_from_addresses_with_nonce(
        &self,
        sdk: &Sdk,
        inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(AddressInfos, Credits, u64), Error> {
        self.top_up_from_addresses_with_nonce_with_wait_result(sdk, inputs, signer, settings)
            .await
            .map(|waited| (waited.value.0, waited.value.1, waited.metadata.height))
    }
}

#[async_trait::async_trait]
impl<S: Signer<PlatformAddress>> TopUpIdentityFromAddressesWithMetadata<S> for Identity {
    async fn top_up_from_addresses_with_metadata(
        &self,
        sdk: &Sdk,
        inputs: BTreeMap<PlatformAddress, Credits>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(AddressInfos, Credits, ResponseMetadata), Error> {
        self.top_up_from_addresses_with_wait_result(sdk, inputs, signer, settings)
            .await
            .map(|waited| (waited.value.0, waited.value.1, waited.metadata))
    }

    async fn top_up_from_addresses_with_nonce_with_metadata(
        &self,
        sdk: &Sdk,
        inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(AddressInfos, Credits, ResponseMetadata), Error> {
        self.top_up_from_addresses_with_nonce_with_wait_result(sdk, inputs, signer, settings)
            .await
            .map(|waited| (waited.value.0, waited.value.1, waited.metadata))
    }
}

/// The [`TopUpIdentityFromAddresses`] writes that return the proved address infos and the
/// identity's balance with what their wait established. Each shares its twin with the
/// `_with_metadata` form: the height those forms return is `metadata.height`.
#[async_trait::async_trait]
pub trait TopUpIdentityFromAddressesWithWaitResult<S: Signer<PlatformAddress>>:
    TopUpIdentityFromAddresses<S>
{
    /// [`TopUpIdentityFromAddresses::top_up_from_addresses`] that returns the address infos and
    /// the identity's new balance with the guarantee, the metadata, the receipt and the state
    /// before the transition's block.
    async fn top_up_from_addresses_with_wait_result(
        &self,
        sdk: &Sdk,
        inputs: BTreeMap<PlatformAddress, Credits>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<(AddressInfos, Credits)>, Error>;

    /// [`TopUpIdentityFromAddresses::top_up_from_addresses_with_nonce`] that returns the
    /// address infos and the identity's new balance with what the wait established.
    async fn top_up_from_addresses_with_nonce_with_wait_result(
        &self,
        sdk: &Sdk,
        inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<(AddressInfos, Credits)>, Error>;
}

#[async_trait::async_trait]
impl<S: Signer<PlatformAddress>> TopUpIdentityFromAddressesWithWaitResult<S> for Identity {
    async fn top_up_from_addresses_with_wait_result(
        &self,
        sdk: &Sdk,
        inputs: BTreeMap<PlatformAddress, Credits>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<(AddressInfos, Credits)>, Error> {
        top_up(sdk, AddressInputs::Fetch(inputs), self, signer, settings).await
    }

    async fn top_up_from_addresses_with_nonce_with_wait_result(
        &self,
        sdk: &Sdk,
        inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<(AddressInfos, Credits)>, Error> {
        top_up(sdk, AddressInputs::Provided(inputs), self, signer, settings).await
    }
}

async fn top_up(
    sdk: &Sdk,
    inputs: AddressInputs,
    identity: &Identity,
    signer: &impl Signer<PlatformAddress>,
    settings: Option<PutSettings>,
) -> Result<TypedWaitResult<(AddressInfos, Credits)>, Error> {
    let placeholder = PlaceholderSigner(signer);
    sdk.ensure_valid_before_signing(
        settings,
        |version| {
            build(
                inputs.for_validation(),
                identity,
                &placeholder,
                settings,
                version,
            )
        },
        sdk.version(),
    )
    .await?;
    let inputs = inputs.resolve(sdk).await?;

    let expected_addresses: BTreeSet<PlatformAddress> = inputs.keys().copied().collect();

    let state_transition = build(inputs, identity, signer, settings, sdk.version()).await?;
    sdk.ensure_valid_state_transition(&state_transition, settings)
        .await?;

    // Only the wait future runs after accepted/possibly accepted submission.
    // Keep preparation and definite broadcast refusals outside the wrapper.
    let (submission, broadcast) =
        TransitionSubmission::submit(&state_transition, sdk, settings).await?;
    wait_after_broadcast(broadcast, async {
        // `metadata.height` pins these proved balance absolutes.
        submission
            .wait_for_affected_state_with_wait_result::<StateTransitionProofResult>(sdk, settings)
            .await?
            .try_map(|st_result| top_up_result(identity.id(), st_result, &expected_addresses))
    })
    .await
}

async fn build(
    inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
    identity: &Identity,
    signer: &impl Signer<PlatformAddress>,
    settings: Option<PutSettings>,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, Error> {
    let user_fee_increase = settings
        .and_then(|s| s.user_fee_increase)
        .unwrap_or_default();
    Ok(
        IdentityTopUpFromAddressesTransition::try_from_inputs_with_signer(
            identity,
            inputs,
            signer,
            user_fee_increase,
            platform_version,
            None,
        )
        .await?,
    )
}

fn top_up_result(
    identity_id: Identifier,
    st_result: StateTransitionProofResult,
    expected_addresses: &BTreeSet<PlatformAddress>,
) -> Result<(AddressInfos, Credits), Error> {
    match st_result {
        StateTransitionProofResult::VerifiedIdentityWithAddressInfos(
            identity,
            address_infos_map,
        ) => {
            if identity.id != identity_id {
                return Err(Error::InvalidProvedResponse(format!(
                    "proof returned identity {} but {} was topped up",
                    identity.id, identity_id
                )));
            }

            let address_infos =
                collect_address_infos_from_proof(address_infos_map, expected_addresses)?;

            let balance = identity.balance.ok_or_else(|| {
                Error::InvalidProvedResponse(
                    "identity proof did not include updated balance".to_string(),
                )
            })?;

            Ok((address_infos, balance))
        }
        other => Err(Error::InvalidProvedResponse(format!(
            "identity top-up proof was expected for {}, but received {:?}",
            identity_id, other
        ))),
    }
}
