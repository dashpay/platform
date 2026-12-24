//! Top up an existing identity's balance from the shielded pool.

use super::broadcast::{
    identity_top_up_from_shielded_pool_requirement, BroadcastStateTransition, TypedWaitResult,
};
use super::put_settings::PutSettings;
use super::validation::ensure_valid_state_transition_structure;
use crate::{Error, Sdk};
use dpp::platform_value::Identifier;
use dpp::shielded::OrchardBundleParams;
use dpp::state_transition::identity_top_up_from_shielded_pool_transition::methods::IdentityTopUpFromShieldedPoolTransitionMethodsV0;
use dpp::state_transition::identity_top_up_from_shielded_pool_transition::IdentityTopUpFromShieldedPoolTransition;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;

/// Spend shielded notes to top up an existing identity's balance (type 21 sibling of
/// `Unshield` with the identity as the output). The bundle must be an already proven
/// Orchard spend whose binding signature commits to `identity_id` and `top_up_amount`
/// (see `dpp::shielded::builder::build_identity_top_up_from_shielded_pool_transition`).
#[async_trait::async_trait]
pub trait IdentityTopUpFromShieldedPool {
    /// Build and structure-check the transition without broadcasting it.
    fn identity_top_up_from_shielded_pool_transition(
        &self,
        identity_id: Identifier,
        top_up_amount: u64,
        bundle: OrchardBundleParams,
    ) -> Result<StateTransition, Error>;

    /// Build, broadcast, and wait for proven execution. Returns the proof result: from a
    /// node at protocol version 16, `VerifiedPartialIdentityWithShieldedNullifiers` (the
    /// credited identity's balance and revision, and the spent nullifiers); from an older
    /// node, `VerifiedIdentityWithShieldedNullifiers` (the whole credited identity and the
    /// spent nullifiers). A wallet only marks notes spent once the top-up is
    /// cryptographically proven included.
    async fn identity_top_up_from_shielded_pool(
        &self,
        identity_id: Identifier,
        top_up_amount: u64,
        bundle: OrchardBundleParams,
        settings: Option<PutSettings>,
    ) -> Result<StateTransitionProofResult, Error>;
}

fn build_transition(
    identity_id: Identifier,
    top_up_amount: u64,
    bundle: OrchardBundleParams,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, ProtocolError> {
    let OrchardBundleParams {
        actions,
        anchor,
        proof,
        binding_signature,
    } = bundle;

    IdentityTopUpFromShieldedPoolTransition::try_from_bundle(
        identity_id,
        actions,
        top_up_amount,
        anchor,
        proof,
        binding_signature,
        platform_version,
    )
}

#[async_trait::async_trait]
impl IdentityTopUpFromShieldedPool for Sdk {
    fn identity_top_up_from_shielded_pool_transition(
        &self,
        identity_id: Identifier,
        top_up_amount: u64,
        bundle: OrchardBundleParams,
    ) -> Result<StateTransition, Error> {
        let state_transition =
            build_transition(identity_id, top_up_amount, bundle, self.version())?;
        ensure_valid_state_transition_structure(&state_transition, self.version())?;

        Ok(state_transition)
    }

    async fn identity_top_up_from_shielded_pool(
        &self,
        identity_id: Identifier,
        top_up_amount: u64,
        bundle: OrchardBundleParams,
        settings: Option<PutSettings>,
    ) -> Result<StateTransitionProofResult, Error> {
        self.identity_top_up_from_shielded_pool_with_wait_result(
            identity_id,
            top_up_amount,
            bundle,
            settings,
        )
        .await
        .map(|waited| waited.value)
    }
}

/// The [`IdentityTopUpFromShieldedPool`] write that returns its verified result with what its wait
/// established.
#[async_trait::async_trait]
pub trait IdentityTopUpFromShieldedPoolWithWaitResult: IdentityTopUpFromShieldedPool {
    /// [`IdentityTopUpFromShieldedPool::identity_top_up_from_shielded_pool`] that returns the
    /// verified result with the guarantee, the metadata, the receipt and the state before the
    /// transition's block.
    async fn identity_top_up_from_shielded_pool_with_wait_result(
        &self,
        identity_id: Identifier,
        top_up_amount: u64,
        bundle: OrchardBundleParams,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<StateTransitionProofResult>, Error>;
}

#[async_trait::async_trait]
impl IdentityTopUpFromShieldedPoolWithWaitResult for Sdk {
    async fn identity_top_up_from_shielded_pool_with_wait_result(
        &self,
        identity_id: Identifier,
        top_up_amount: u64,
        bundle: OrchardBundleParams,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<StateTransitionProofResult>, Error> {
        // Refused before the transition is built when the network does not serve it yet;
        // the broadcast checks it again.
        self.establish_protocol_requirement(
            identity_top_up_from_shielded_pool_requirement(),
            settings.map(|settings| settings.request_settings),
        )
        .await?;
        let state_transition =
            build_transition(identity_id, top_up_amount, bundle, self.version())?;
        self.ensure_valid_state_transition(&state_transition, settings)
            .await?;
        state_transition
            .broadcast_and_wait_for_affected_state_with_wait_result::<StateTransitionProofResult>(
                self, settings,
            )
            .await
    }
}
