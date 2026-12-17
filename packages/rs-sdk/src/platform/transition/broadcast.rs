use super::batch::{BatchError, BatchResult, VerifiedBatchFinalState, VerifiedWait};
use super::broadcast_request::BroadcastRequestForStateTransition;
use super::broadcast_request::{checked_broadcast_request, TransitionSubmission};
use super::put_settings::PutSettings;
use crate::error::StateTransitionBroadcastError;
#[cfg(feature = "mocks")]
use crate::mock::MockDashPlatformSdk;
use crate::platform::ProtocolRequirement;
use crate::sdk::quorum_key::{verify_fetching_quorum_keys, KeyFetchFailure};
use crate::sync::retry;
use crate::{Error, Sdk};
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
    wait_for_state_transition_result_response_v0, wait_for_state_transition_result_response_v1,
};
use dapi_grpc::platform::v0::{
    wait_for_state_transition_result_response, BroadcastStateTransitionRequest,
    BroadcastStateTransitionResponse, ResponseMetadata,
    StateTransitionBroadcastError as StateTransitionBroadcastErrorProto,
    WaitForStateTransitionResultResponse,
};
use dpp::fee::Credits;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransition;
use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use dpp::state_transition::proof_result::{
    StateTransitionProofGuarantee, StateTransitionProofOutcome, StateTransitionProofResult,
};
use dpp::state_transition::split_form::ENVELOPE_MARKER;
use dpp::state_transition::StateTransition;
use dpp::system_data_contracts::SystemDataContract;
use dpp::version::feature_initial_protocol_versions::{
    IDENTITY_TOP_UP_FROM_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION,
    PRIVATE_DOCUMENT_CREATE_FROM_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION,
    SHIELD_FROM_IDENTITY_INITIAL_PROTOCOL_VERSION, TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION,
};
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive_proof_verifier::verify_wait_transaction_receipt;
use rs_dapi_client::transport::TransportError;
use rs_dapi_client::AddressList;
use rs_dapi_client::CanRetry;
use rs_dapi_client::DapiClientError;
use rs_dapi_client::ExecutionError;
use rs_dapi_client::ExecutionResult;
use rs_dapi_client::WrapToExecutionResult;
use rs_dapi_client::{DapiRequest, DapiRequestExecutor, InnerInto, IntoInner, RequestSettings};
use std::future::Future;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use tracing::{debug, trace, warn};

pub(super) fn use_batch_wait_v1(
    transition: &StateTransition,
    platform_version: &PlatformVersion,
) -> bool {
    matches!(transition, StateTransition::Batch(_))
        && platform_version
            .drive
            .methods
            .prove
            .prove_batch_state_transition
            .is_some()
}

/// Legacy waits keep the V0 response for single items, including on networks
/// that support receipts for batch intents.
fn use_legacy_wait_v1(transition: &StateTransition, platform_version: &PlatformVersion) -> bool {
    use_batch_wait_v1(transition, platform_version)
        && Drive::state_transition_may_have_merged_proof(transition)
}

const DPNS_REGISTRATION_BROADCAST_RETRIES: usize = 2;

#[cfg(test)]
pub(super) mod retry_tests;

/// The gRPC method a state transition is sent with.
pub(crate) const BROADCAST_STATE_TRANSITION_METHOD: &str = "broadcast_state_transition";

/// What a private document create from the shielded pool (type 29) needs: every node serves
/// it from protocol version 15.
pub(crate) fn private_document_create_requirement() -> ProtocolRequirement {
    ProtocolRequirement {
        protocol_version: PRIVATE_DOCUMENT_CREATE_FROM_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION,
        method: BROADCAST_STATE_TRANSITION_METHOD,
        feature: Some("private document create from shielded pool transitions"),
    }
}

/// What a shield from an identity's balance (type 21) needs: every node serves it from
/// protocol version 14. Wallets check it before they prove or save the transition
/// ([`Sdk::ensure_protocol_requirement`]); the broadcast checks it again.
pub fn shield_from_identity_requirement() -> ProtocolRequirement {
    ProtocolRequirement {
        protocol_version: SHIELD_FROM_IDENTITY_INITIAL_PROTOCOL_VERSION,
        method: BROADCAST_STATE_TRANSITION_METHOD,
        feature: Some("shield from identity transitions"),
    }
}

/// What a top-up of an identity from the shielded pool (type 22) needs: every node serves
/// it from protocol version 14. Wallets check it before they reserve notes or prove the
/// transition ([`Sdk::ensure_protocol_requirement`]); the broadcast checks it again.
pub fn identity_top_up_from_shielded_pool_requirement() -> ProtocolRequirement {
    ProtocolRequirement {
        protocol_version: IDENTITY_TOP_UP_FROM_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION,
        method: BROADCAST_STATE_TRANSITION_METHOD,
        feature: Some("identity top up from shielded pool transitions"),
    }
}

/// What a token purchase paid from the shielded credit pool (type 28) needs: every node serves
/// it from protocol version 14, with the token shielded pools. Wallets check it before they
/// reserve notes or prove the transition ([`Sdk::ensure_protocol_requirement`]); the broadcast
/// checks it again.
pub fn token_purchase_from_shielded_pool_requirement() -> ProtocolRequirement {
    ProtocolRequirement {
        protocol_version: TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION,
        method: BROADCAST_STATE_TRANSITION_METHOD,
        feature: Some("token purchase from shielded pool transitions"),
    }
}

/// What a token shielded transfer paid from the shielded credit pool (type 26) needs: every node
/// serves it from protocol version 14, with the token shielded pools. Wallets check it before they
/// reserve notes or prove the transition ([`Sdk::ensure_protocol_requirement`]); the broadcast
/// checks it again.
pub fn token_shielded_transfer_with_shielded_fee_requirement() -> ProtocolRequirement {
    ProtocolRequirement {
        protocol_version: TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION,
        method: BROADCAST_STATE_TRANSITION_METHOD,
        feature: Some("token shielded transfer transitions"),
    }
}

/// What a token unshield paid from the shielded credit pool (type 27) needs: every node serves
/// it from protocol version 14, with the token shielded pools. Wallets check it before they
/// reserve notes or prove the transition ([`Sdk::ensure_protocol_requirement`]); the broadcast
/// checks it again.
pub fn token_unshield_with_shielded_fee_requirement() -> ProtocolRequirement {
    ProtocolRequirement {
        protocol_version: TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION,
        method: BROADCAST_STATE_TRANSITION_METHOD,
        feature: Some("token unshield transitions"),
    }
}

/// The protocol version `transition`'s kind needs before every node serves it, for a kind
/// newer than every node may run: nodes of an older release reject it, which the client would
/// take for the transition's own rejection. The broadcast gate applies it; a caller that keeps
/// saved transitions to send again checks it first with [`Sdk::ensure_protocol_requirement`],
/// so a local refusal does not count as a send.
///
/// This lists only the kinds the SDK's broadcast gate checks. `None` means no broadcast
/// preflight is registered for the kind, not that every node accepts it: Drive-ABCI keeps its
/// own activation checks (for example `IdentityKeyLimitsUpdate` below protocol version 14).
pub fn transition_protocol_requirement(
    transition: &StateTransition,
) -> Option<ProtocolRequirement> {
    match transition {
        // Version 1, which names a bucket, from protocol version 16, and version 0 from 15:
        // from the transition's own range, as consensus applies it
        StateTransition::PrivateDocumentCreateFromShieldedPool(_) => Some(ProtocolRequirement {
            protocol_version: *transition.active_version_range().start(),
            ..private_document_create_requirement()
        }),
        StateTransition::ShieldFromIdentity(_) => Some(shield_from_identity_requirement()),
        StateTransition::IdentityTopUpFromShieldedPool(_) => {
            Some(identity_top_up_from_shielded_pool_requirement())
        }
        StateTransition::TokenPurchaseFromShieldedPool(_) => {
            Some(token_purchase_from_shielded_pool_requirement())
        }
        StateTransition::TokenShieldedTransferWithShieldedFee(_) => {
            Some(token_shielded_transfer_with_shielded_fee_requirement())
        }
        StateTransition::TokenUnshieldWithShieldedFee(_) => {
            Some(token_unshield_with_shielded_fee_requirement())
        }
        _ => None,
    }
}

#[async_trait::async_trait]
pub trait BroadcastStateTransition {
    async fn broadcast(&self, sdk: &Sdk, settings: Option<PutSettings>) -> Result<(), Error>;
    /// Waits for the result of a transition sent in the legacy form and verifies its proof STRICTLY:
    /// succeeds only when the proof establishes that this specific
    /// transition executed. A merged batch snapshot requires a verified
    /// success receipt. Without one, the snapshot alone yields
    /// [`Error::ExecutionNotProved`], even after a successful broadcast.
    /// A reported batch refusal also yields this error unless a verified
    /// receipt confirms the nonzero code.
    /// For the transition families whose proofs can
    /// only authenticate the affected state (balance top-ups, credit
    /// transfers and withdrawals, address funds movements, shields,
    /// no-history token operations, key limits updates, contract updates,
    /// contract moderation and fee claims, and creates and deletes of
    /// indexOnly documents), this returns
    /// [`Error::ExecutionNotProved`] — use
    /// [`wait_for_affected_state`](Self::wait_for_affected_state) for those
    /// flows and treat the result as a height-pinned snapshot.
    async fn wait_for_response<T: TryFrom<StateTransitionProofResult> + Send>(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<T, Error>;
    /// Like [`wait_for_response`](Self::wait_for_response), but also
    /// returns the quorum-authenticated response metadata.
    /// `metadata.height` is the committed block the proof attests —
    /// callers that persist proof-attested absolute balances need it as
    /// the balance's height pin
    /// (`dash_sdk::platform::address_sync::AddressFunds::as_of_height`).
    async fn wait_for_response_with_metadata<T: TryFrom<StateTransitionProofResult> + Send>(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<(T, ResponseMetadata), Error>;
    /// Waits for the result of a transition sent in the legacy form, accepting proofs that only
    /// authenticate the state the transition affects (keys derived from the
    /// transition, values as of the proof's block). The result is a
    /// verified, height-pinned snapshot — NOT evidence that this specific
    /// transition executed. Execution-proved outcomes are accepted too,
    /// since they carry the strictly stronger guarantee.
    async fn wait_for_affected_state<T: TryFrom<StateTransitionProofResult> + Send>(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<T, Error>;
    /// Like [`wait_for_affected_state`](Self::wait_for_affected_state), but
    /// also returns the quorum-authenticated response metadata (see
    /// [`wait_for_response_with_metadata`](Self::wait_for_response_with_metadata)
    /// for why callers persisting balances need `metadata.height`).
    async fn wait_for_affected_state_with_metadata<T: TryFrom<StateTransitionProofResult> + Send>(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<(T, ResponseMetadata), Error>;
    /// Broadcasts and then waits STRICTLY (see
    /// [`wait_for_response`](Self::wait_for_response)).
    async fn broadcast_and_wait<T: TryFrom<StateTransitionProofResult> + Send>(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<T, Error>;
    /// Like [`broadcast_and_wait`](Self::broadcast_and_wait), but also
    /// returns the quorum-authenticated response metadata (see
    /// [`wait_for_response_with_metadata`](Self::wait_for_response_with_metadata)).
    async fn broadcast_and_wait_with_metadata<T: TryFrom<StateTransitionProofResult> + Send>(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<(T, ResponseMetadata), Error>;
    /// Broadcasts and then waits, accepting affected-state snapshots (see
    /// [`wait_for_affected_state`](Self::wait_for_affected_state)).
    async fn broadcast_and_wait_for_affected_state<T: TryFrom<StateTransitionProofResult> + Send>(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<T, Error>;
    /// Like [`broadcast_and_wait_for_affected_state`](Self::broadcast_and_wait_for_affected_state),
    /// but also returns the quorum-authenticated response metadata.
    async fn broadcast_and_wait_for_affected_state_with_metadata<
        T: TryFrom<StateTransitionProofResult> + Send,
    >(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<(T, ResponseMetadata), Error>;
}

#[async_trait::async_trait]
impl BroadcastStateTransition for StateTransition {
    async fn broadcast(&self, sdk: &Sdk, settings: Option<PutSettings>) -> Result<(), Error> {
        let (_, result) = TransitionSubmission::submit(self, sdk, settings).await?;
        result
    }

    async fn wait_for_response<T: TryFrom<StateTransitionProofResult> + Send>(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<T, Error> {
        self.wait_for_response_with_metadata::<T>(sdk, settings)
            .await
            .map(|(result, _metadata)| result)
    }

    async fn wait_for_response_with_metadata<T: TryFrom<StateTransitionProofResult> + Send>(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<(T, ResponseMetadata), Error> {
        TransitionSubmission::for_legacy_wait(self)?
            .wait_for_execution(sdk, settings)
            .await
    }

    async fn wait_for_affected_state<T: TryFrom<StateTransitionProofResult> + Send>(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<T, Error> {
        self.wait_for_affected_state_with_metadata::<T>(sdk, settings)
            .await
            .map(|(result, _metadata)| result)
    }

    async fn wait_for_affected_state_with_metadata<
        T: TryFrom<StateTransitionProofResult> + Send,
    >(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<(T, ResponseMetadata), Error> {
        TransitionSubmission::for_legacy_wait(self)?
            .wait_for_affected_state(sdk, settings)
            .await
    }

    async fn broadcast_and_wait_for_affected_state<
        T: TryFrom<StateTransitionProofResult> + Send,
    >(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<T, Error> {
        self.broadcast_and_wait_for_affected_state_with_metadata::<T>(sdk, settings)
            .await
            .map(|(result, _metadata)| result)
    }

    async fn broadcast_and_wait_for_affected_state_with_metadata<
        T: TryFrom<StateTransitionProofResult> + Send,
    >(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<(T, ResponseMetadata), Error> {
        trace!(state_transition = %self.name(), "broadcast_and_wait_for_affected_state: start");
        let result = async {
            let (submission, broadcast) = TransitionSubmission::submit(self, sdk, settings).await?;
            wait_after_broadcast(broadcast, submission.wait_for_affected_state(sdk, settings)).await
        }
        .await;
        match &result {
            Ok(_) => trace!("broadcast_and_wait_for_affected_state: complete success"),
            Err(e) => warn!(error = ?e, "broadcast_and_wait_for_affected_state: failed"),
        }
        result
    }

    async fn broadcast_and_wait<T: TryFrom<StateTransitionProofResult> + Send>(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<T, Error> {
        self.broadcast_and_wait_with_metadata::<T>(sdk, settings)
            .await
            .map(|(result, _metadata)| result)
    }

    async fn broadcast_and_wait_with_metadata<T: TryFrom<StateTransitionProofResult> + Send>(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<(T, ResponseMetadata), Error> {
        trace!(state_transition = %self.name(), "broadcast_and_wait: start");
        trace!("broadcast_and_wait: step 1 - broadcasting");
        let result = async {
            let (submission, broadcast) = TransitionSubmission::submit(self, sdk, settings).await?;
            if Drive::state_transition_may_have_merged_proof(self) {
                // Keep transport and verification failures unconfirmed. Apply the
                // strict policy to a completed wait so its typed errors survive.
                let wait = wait_after_broadcast(
                    broadcast,
                    submission.wait_for_legacy_result(sdk, settings),
                )
                .await?;
                return strict_batch_proof(wait);
            }
            wait_after_broadcast(broadcast, submission.wait_for_execution(sdk, settings)).await
        }
        .await;
        match &result {
            Ok(_) => trace!("broadcast_and_wait: complete success"),
            Err(e) => warn!(error = ?e, "broadcast_and_wait: failed"),
        }
        result
    }
}

impl<'a> TransitionSubmission<'a> {
    /// Check network support before preparing the request. Keep the submission available
    /// when the relay response leaves its acceptance uncertain.
    pub(crate) async fn submit(
        transition: &'a StateTransition,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<(Self, Result<(), Error>), Error> {
        sdk.ensure_network_serves(
            transition_protocol_requirement(transition),
            settings.map(|settings| settings.request_settings),
        )
        .await?;

        let request = match checked_broadcast_request(transition, sdk.version()) {
            Ok(request) => request,
            Err(error) => {
                handle_broadcast_error(transition, sdk, &error).await;
                return Err(error);
            }
        };
        let submission = Self::from_request(transition, request);
        let result = submission.send(sdk, settings, Error::from).await;
        Ok((submission, result))
    }

    /// Send a request built elsewhere, after the same network check [`Self::submit`] runs.
    /// Keep the submission available when the relay response leaves its acceptance uncertain.
    pub(super) async fn submit_request(
        transition: &'a StateTransition,
        request: BroadcastStateTransitionRequest,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<(Self, Result<(), Error>), Error> {
        sdk.ensure_network_serves(
            transition_protocol_requirement(transition),
            settings.map(|settings| settings.request_settings),
        )
        .await?;
        let submission = Self::from_request(transition, request);
        let convert = if matches!(transition, StateTransition::Batch(_)) {
            batch_broadcast_error
        } else {
            Error::from
        };
        let result = submission.send(sdk, settings, convert).await;
        Ok((submission, result))
    }

    /// Send a checked request. Only `submit` and `submit_request` call it, after the network
    /// check.
    async fn send(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
        convert: fn(DapiClientError) -> Error,
    ) -> Result<(), Error> {
        let request_settings = settings.map_or(sdk.dapi_client_settings, |settings| {
            sdk.dapi_client_settings
                .override_by(settings.request_settings)
        });
        let result = broadcast_with_retries(
            self,
            sdk.address_list(),
            request_settings,
            |request, settings| async move {
                sdk.execute(request, settings)
                    .await
                    .map_err(|error| ExecutionError {
                        inner: convert(error.inner),
                        possibly_accepted: error.possibly_accepted,
                        address: error.address,
                        retries: error.retries,
                    })
            },
        )
        .await;
        if let Err(error) = &result {
            handle_broadcast_error(self.transition, sdk, &error.inner).await;
        }
        finish_broadcast(result)
    }

    pub(super) async fn wait_for_execution<T: TryFrom<StateTransitionProofResult> + Send>(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<(T, ResponseMetadata), Error> {
        self.wait_for_strict_result(sdk, settings)
            .await?
            .into_proof()
    }

    async fn wait_for_strict_result(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<LegacyWaitResult, Error> {
        self.wait_for_legacy_result(sdk, settings)
            .await?
            .into_strict_result()
    }

    pub(super) async fn wait_for_affected_state<T: TryFrom<StateTransitionProofResult> + Send>(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<(T, ResponseMetadata), Error> {
        let (outcome, metadata) = self.wait_for_outcome(sdk, settings).await?;
        convert_proof_result::<T>(accept_affected_state(outcome)).map(|c| (c, metadata))
    }
}

/// Keep the CheckTx item hint until the batch reads it alongside the
/// consensus cause. Other errors retain normal SDK conversion.
pub(super) fn batch_broadcast_error(error: DapiClientError) -> Error {
    match &error {
        DapiClientError::Transport(TransportError::Grpc(status))
            if status.metadata().contains_key("dash-batch-item-index") =>
        {
            Error::DapiClientError(error)
        }
        _ => Error::from(error),
    }
}

async fn handle_broadcast_error(transition: &StateTransition, sdk: &Sdk, error: &Error) {
    if let Some(owner) = transition.owner_id() {
        sdk.refresh_identity_nonce(&owner).await;
    }
    sdk.read_switches_after_refusal(error).await;
}

/// Preserve attempt history before projecting the execution envelope.
fn finish_broadcast(
    result: ExecutionResult<BroadcastStateTransitionResponse, Error>,
) -> Result<(), Error> {
    result.map(|_| ()).map_err(|error| {
        if error.is_possibly_accepted() {
            error.inner.into_unconfirmed()
        } else {
            error.inner
        }
    })
}

/// Check the SAME signed transition after possible submission. No replacement is built here.
pub(crate) async fn wait_after_broadcast<T>(
    broadcast: Result<(), Error>,
    wait: impl Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    if let Err(error) = broadcast {
        if !broadcast_may_have_been_accepted(&error) {
            return Err(error);
        }
        // A later node's reported refusal cannot erase an earlier possible delivery.
        // Its error metadata does not prove that the signed bytes were never accepted.
        debug!(
            ?error,
            "checking the original submission after an uncertain acknowledgement"
        );
    }
    // Result-stream errors are decoded before proof/signature verification. Even a typed
    // consensus cause does not authenticate failure of the original submission.
    wait.await.map_err(Error::into_unconfirmed)
}

fn broadcast_may_have_been_accepted(error: &Error) -> bool {
    match error {
        Error::StateTransitionResultUnconfirmed(_)
        | Error::AlreadyExists(_)
        | Error::TimeoutReached(..) => true,
        Error::NoAvailableAddressesToRetry(inner) => broadcast_may_have_been_accepted(inner),
        _ => false,
    }
}

/// DPNS registration has two separate creates. Fail over each signed create,
/// never restart the registration (which would generate a new preorder salt).
/// Communication retries retain the same bytes; concrete Drive refusals are terminal.
async fn broadcast_with_retries<Fut, Execute>(
    submission: &TransitionSubmission<'_>,
    addresses: &AddressList,
    mut settings: RequestSettings,
    mut execute: Execute,
) -> ExecutionResult<BroadcastStateTransitionResponse, Error>
where
    Fut: Future<Output = ExecutionResult<BroadcastStateTransitionResponse, Error>> + Send,
    Execute: FnMut(BroadcastStateTransitionRequest, RequestSettings) -> Fut + Send,
{
    let dpns_stage = dpns_registration_document_type(submission.transition);
    let is_dpns_registration = dpns_stage.is_some();
    if is_dpns_registration {
        // Include any lower-level transport retries in the same three-send
        // budget. An explicitly smaller caller budget must still win.
        settings.retries = Some(
            settings
                .finalize()
                .retries
                .min(DPNS_REGISTRATION_BROADCAST_RETRIES),
        );
    }
    let dpns_transaction_id = dpns_stage.map(|_| hex::encode(submission.id()));
    let transaction_id = dpns_transaction_id.as_deref();
    let broadcast_attempts = AtomicUsize::new(0);
    let attempts = &broadcast_attempts;
    let factory = |settings| {
        let response = execute(submission.request().clone(), settings);
        async move {
            let result = response.await;
            // Successful retry results only report the lower layer's latest
            // attempt count. Accumulate every dispatch, including its transport
            // retries; running out of addresses adds no new dispatch.
            if let (Some(stage), Some(transaction_id)) = (dpns_stage, transaction_id) {
                let sent = match &result {
                    Ok(response) => response.retries.saturating_add(1),
                    Err(error) => error
                        .retries
                        .saturating_add(usize::from(!error.is_no_available_addresses())),
                };
                let attempts = attempts
                    .fetch_add(sent, Ordering::Relaxed)
                    .saturating_add(sent);
                match &result {
                    Ok(response) => debug!(
                        stage,
                        transaction_id,
                        node = %response.address,
                        attempts,
                        result = "accepted_for_processing",
                        "DPNS registration: broadcast attempt finished"
                    ),
                    Err(error) => warn!(
                        stage,
                        transaction_id,
                        node = ?error.address,
                        attempts,
                        result = "failed",
                        "DPNS registration: broadcast attempt finished"
                    ),
                }
            }
            result
        }
    };
    retry(addresses, settings, factory).await
}

fn dpns_registration_document_type(transition: &StateTransition) -> Option<&str> {
    let StateTransition::Batch(batch) = transition else {
        return None;
    };
    if batch.transitions_len() != 1 {
        return None;
    }
    let BatchedTransitionRef::Document(document @ DocumentTransition::Create(_)) =
        batch.first_transition()?
    else {
        return None;
    };
    if document.data_contract_id() != SystemDataContract::DPNS.id() {
        return None;
    }
    match document.document_type_name().as_str() {
        name @ ("preorder" | "domain") => Some(name),
        _ => None,
    }
}

pub(super) fn strict_batch_proof<T: TryFrom<StateTransitionProofResult>>(
    wait: VerifiedWait,
) -> Result<(T, ResponseMetadata), Error> {
    wait.into_strict_result()?.into_proof()
}

/// Reject snapshot outcomes for the strict wait APIs with a typed error.
pub fn require_execution_proved(
    outcome: StateTransitionProofOutcome,
) -> Result<StateTransitionProofResult, Error> {
    let (guarantee, result, _owner_balance) = outcome.into_parts();
    match guarantee {
        StateTransitionProofGuarantee::ExecutionProved => Ok(result),
        StateTransitionProofGuarantee::AffectedState => Err(Error::ExecutionNotProved(
            format!(
                "received a verified {} snapshot for this transition family; wait with the affected-state APIs instead (wait_for_affected_state in Rust, waitForAffectedState or broadcastAndWaitForAffectedState in JavaScript) and treat the result as a height-pinned snapshot",
                result
            ),
        )),
    }
}

/// Accept either tag for the affected-state wait APIs: an execution-proved
/// outcome carries a strictly stronger guarantee than the snapshot requested.
fn accept_affected_state(outcome: StateTransitionProofOutcome) -> StateTransitionProofResult {
    outcome.into_result()
}

/// Convert the verified inner result into the caller's expected type.
pub fn convert_proof_result<T: TryFrom<StateTransitionProofResult>>(
    result: StateTransitionProofResult,
) -> Result<T, Error> {
    let variant_name = result.to_string();
    T::try_from(result).map_err(|_| {
        Error::InvalidProvedResponse(format!(
            "invalid proved response: cannot convert from {} to {}",
            variant_name,
            std::any::type_name::<T>(),
        ))
    })
}

#[cfg(feature = "mocks")]
impl MockDashPlatformSdk {
    /// Answer a legacy batch submission and its V1 wait once. Only the merged
    /// snapshot is stubbed. The receipt must verify against the submitted bytes.
    pub async fn expect_batch_wait(
        &mut self,
        transition: &StateTransition,
        response: WaitForStateTransitionResultResponse,
        snapshot: VerifiedBatchFinalState,
    ) -> Result<(), Error> {
        let submission = TransitionSubmission::for_legacy_wait(transition)?;
        let metadata = match &response.version {
            Some(wait_for_state_transition_result_response::Version::V1(wait)) => {
                wait.metadata.clone()
            }
            _ => None,
        }
        .ok_or_else(|| Error::Config("expected V1 batch snapshot metadata".into()))?;
        self.expect_request(submission.request(), BroadcastStateTransitionResponse {})
            .await?;
        self.expect_request(&submission.wait_request_v1(), response)
            .await?;
        self.batch_snapshots
            .insert(submission.id(), (snapshot, metadata));
        Ok(())
    }
}

/// The result of a legacy-form wait, retaining the owner balance and any batch receipt.
#[derive(Debug)]
pub enum LegacyWaitResult {
    State {
        result: Box<StateTransitionProofResult>,
        owner_balance: Option<Credits>,
        metadata: ResponseMetadata,
    },
    Batch(BatchResult),
}

impl VerifiedWait {
    fn into_strict_result(self) -> Result<LegacyWaitResult, Error> {
        self.into_legacy_result(require_execution_proved, Self::into_strict_batch_result)
    }

    /// V0 refusals are already SDK errors. Only V1 can carry a refusal
    /// alongside an independently verifiable batch receipt.
    fn into_legacy_result<E>(
        self,
        state: fn(StateTransitionProofOutcome) -> Result<StateTransitionProofResult, E>,
        batch: fn(Self) -> Result<BatchResult, E>,
    ) -> Result<LegacyWaitResult, E> {
        match self {
            Self::State {
                outcome, metadata, ..
            } if !matches!(
                outcome.result(),
                StateTransitionProofResult::VerifiedBatchFinalState(_)
            ) =>
            {
                let owner_balance = outcome.owner_balance();
                Ok(LegacyWaitResult::State {
                    result: Box::new(state(*outcome)?),
                    owner_balance,
                    metadata,
                })
            }
            wait => batch(wait).map(LegacyWaitResult::Batch),
        }
    }
}

impl LegacyWaitResult {
    fn into_proof<T: TryFrom<StateTransitionProofResult>>(
        self,
    ) -> Result<(T, ResponseMetadata), Error> {
        let (result, metadata) = match self {
            Self::State {
                result, metadata, ..
            } => (*result, metadata),
            Self::Batch(batch) => (
                StateTransitionProofResult::VerifiedBatchFinalState(VerifiedBatchFinalState {
                    items: batch.items,
                    batch_cells: batch.batch_cells,
                }),
                batch.metadata,
            ),
        };
        Ok((convert_proof_result(result)?, metadata))
    }
}

/// Wait for execution of a legacy-form transition, retaining the evidence for bindings.
/// Split submissions must wait through their intent to use the submitted transaction id.
pub async fn wait_for_strict_result(
    sdk: &Sdk,
    transition: &StateTransition,
    settings: Option<PutSettings>,
) -> Result<LegacyWaitResult, Error> {
    TransitionSubmission::for_legacy_wait(transition)?
        .wait_for_strict_result(sdk, settings)
        .await
}

/// Accept a verified snapshot without requiring a success receipt. Batch
/// refusals keep the node's item hint and any independently verified receipt.
pub async fn wait_for_affected_result(
    sdk: &Sdk,
    transition: &StateTransition,
    settings: Option<PutSettings>,
) -> Result<LegacyWaitResult, BatchError> {
    TransitionSubmission::for_legacy_wait(transition)?
        .wait_for_legacy_result(sdk, settings)
        .await?
        .into_legacy_result(
            |outcome| Ok(accept_affected_state(outcome)),
            VerifiedWait::into_batch_result,
        )
}

/// Wait for a legacy-form transition by serializing it to recover the request.
#[async_trait::async_trait]
pub trait WaitForOutcome {
    async fn wait_for_outcome_with_metadata(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<(StateTransitionProofOutcome, ResponseMetadata), Error>;
}

#[async_trait::async_trait]
impl WaitForOutcome for StateTransition {
    async fn wait_for_outcome_with_metadata(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<(StateTransitionProofOutcome, ResponseMetadata), Error> {
        TransitionSubmission::for_legacy_wait(self)?
            .wait_for_outcome(sdk, settings)
            .await
    }
}

impl TransitionSubmission<'_> {
    /// Verify the result using the exact broadcast request, including when
    /// the wait is retried or verification needs to fetch a quorum key.
    pub(crate) async fn wait_for_outcome(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<(StateTransitionProofOutcome, ResponseMetadata), Error> {
        match self.wait_for_legacy_result(sdk, settings).await? {
            VerifiedWait::State {
                outcome, metadata, ..
            } => Ok((*outcome, metadata)),
            VerifiedWait::Refusal { error, .. } => Err((*error).into()),
        }
    }

    async fn wait_for_legacy_result(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<VerifiedWait, Error> {
        let v1 = use_legacy_wait_v1(self.transition, sdk.version());
        self.wait_verified(sdk, settings, v1).await
    }

    pub(super) async fn wait_verified(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
        v1: bool,
    ) -> Result<VerifiedWait, Error> {
        self.wait_with_verifier(sdk, settings, v1, |request, response| async move {
            #[cfg(feature = "mocks")]
            if let Some((snapshot, metadata)) = sdk.take_mock_batch_snapshot(&self.id()).await {
                return Ok((
                    StateTransitionProofOutcome::affected_state(
                        StateTransitionProofResult::VerifiedBatchFinalState(snapshot),
                    ),
                    metadata,
                ));
            }
            let provider = sdk.context_provider_arc();
            let (outcome, metadata, _) = sdk
                .verify_fetching_quorum_key::<BroadcastStateTransitionRequest, StateTransitionProofOutcome>(
                    request, response, provider.as_ref(), "wait_for_state_transition_result",
                ).await?;
            let outcome = outcome.ok_or_else(|| Error::InvalidProvedResponse(
                "state transition result missing from verified proof".into()
            ))?;
            Ok((outcome, metadata))
        }).await
    }

    pub(super) async fn wait_with_verifier<F, Fut>(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
        v1: bool,
        verify: F,
    ) -> Result<VerifiedWait, Error>
    where
        F: Fn(BroadcastStateTransitionRequest, WaitForStateTransitionResultResponse) -> Fut + Sync,
        Fut: Future<Output = Result<(StateTransitionProofOutcome, ResponseMetadata), Error>> + Send,
    {
        let verify = &verify;
        let transaction_id = hex::encode(self.id());
        trace!(%transaction_id, "wait: start");

        let retry_settings = match settings {
            Some(s) => sdk.dapi_client_settings.override_by(s.request_settings),
            None => sdk.dapi_client_settings,
        };

        let wait_request = if v1 {
            self.wait_request_v1()
        } else {
            self.wait_request()
        };
        let wait_request = &wait_request;
        let factory = |request_settings: RequestSettings| async move {
            trace!("wait: executing request");
            let response = wait_request
                .clone()
                .execute(sdk, request_settings)
                .await
                .inner_into()?;
            trace!("wait: received response");

            let grpc_response: &WaitForStateTransitionResultResponse = &response.inner;
            let mut state_response = grpc_response.clone();
            let mut item_index = None;
            let mut receipt = None;
            let refusal = match &mut state_response.version {
                Some(wait_for_state_transition_result_response::Version::V0(result)) if !v1 => {
                    match &result.result {
                        Some(wait_for_state_transition_result_response_v0::Result::Error(e)) => {
                            Some(e.clone())
                        }
                        _ => None,
                    }
                }
                Some(wait_for_state_transition_result_response::Version::V1(result)) if v1 => {
                    // Verify once over the exact transaction (without the sidecar). FromProof
                    // below receives only the snapshot and the locally joined transition.
                    if result.transaction_receipt.take().is_some() {
                        let provider = sdk.context_provider_arc();
                        let verified: Option<drive_proof_verifier::VerifiedTransactionReceipt> =
                            verify_fetching_quorum_keys(provider.as_ref(), 1, || {
                                verify_wait_transaction_receipt(
                                    &self.request().state_transition,
                                    grpc_response,
                                    provider.as_ref(),
                                )
                            })
                            .await
                            .map_err(|failure| match failure {
                                KeyFetchFailure::Refused(e) => Error::from(*e),
                                KeyFetchFailure::Decided(e) => *e,
                            })
                            .wrap_to_execution_result(&response)?
                            .inner;
                        receipt = verified.map(Into::into);
                    }
                    match &result.result {
                        Some(wait_for_state_transition_result_response_v1::Result::Error(e)) => {
                            item_index = e.item_index;
                            Some(StateTransitionBroadcastErrorProto {
                                code: e.code,
                                message: e.message.clone(),
                                data: e.data.clone(),
                            })
                        }
                        _ => None,
                    }
                }
                _ => {
                    return Err(Error::InvalidProvedResponse(
                        "wrong wait response version".into(),
                    ))
                    .wrap_to_execution_result(&response)
                }
            };
            if let Some(e) = refusal {
                if !v1 {
                    let error: StateTransitionBroadcastError =
                        StateTransitionBroadcastError::try_from(e)
                            .wrap_to_execution_result(&response)?
                            .inner;
                    return Err(Error::from(error)).wrap_to_execution_result(&response);
                }
                // The node's detail is outside the receipt. An unreadable hint
                // cannot undo a verified inclusion or change its result code.
                let error = StateTransitionBroadcastError::try_from(e.clone()).unwrap_or(
                    StateTransitionBroadcastError {
                        code: e.code,
                        message: e.message,
                        cause: None,
                    },
                );
                return Ok::<_, Error>(VerifiedWait::Refusal {
                    error: Box::new(error),
                    item_index,
                    receipt,
                })
                .wrap_to_execution_result(&response);
            }

            let state_request: BroadcastStateTransitionRequest =
                if self.request().state_transition.first() == Some(&ENVELOPE_MARKER) {
                    self.transition
                        .broadcast_request_for_state_transition()
                        .wrap_to_execution_result(&response)?
                        .inner
                } else {
                    self.request().clone()
                };
            let (outcome, metadata) = verify(state_request, state_response)
                .await
                .wrap_to_execution_result(&response)?
                .inner;

            trace!("wait: proof verification successful");
            trace!(
                result_variant = %outcome.result().to_string(),
                execution_proved = outcome.is_execution_proved(),
                "wait: result variant"
            );

            Ok::<_, Error>(VerifiedWait::State {
                outcome: Box::new(outcome),
                metadata,
                receipt,
            })
            .wrap_to_execution_result(&response)
        };

        let future = retry(sdk.address_list(), retry_settings, factory);
        // run the future with or without timeout, depending on the settings
        let wait_timeout = settings.and_then(|s| s.wait_timeout);

        trace!(timeout = ?wait_timeout, "wait: starting retry mechanism");

        let result = match wait_timeout {
            Some(timeout) => {
                trace!(?timeout, "wait: waiting with timeout");
                match tokio::time::timeout(timeout, future).await {
                    Ok(result) => result.into_inner(),
                    Err(e) => {
                        warn!(?timeout, "wait: timeout reached");
                        Err(Error::TimeoutReached(
                            timeout,
                            format!("Timeout waiting for result of {} (tx id: {}) affecting object {}: {:?}",
                            self.transition.name(),
                            transaction_id,
                            self.transition.unique_identifiers().join(","),
                            e),
                        ))
                    }
                }
            }
            None => {
                trace!("wait: waiting without timeout");
                future.await.into_inner()
            }
        };
        // A switch flipped after check tx took the transition refuses it in the block, so
        // the refusal by the switch of a key type can arrive here too. The read comes after
        // the wait's own time limit, so it cannot turn a refusal that arrived in time into
        // a timeout.
        match &result {
            Err(error) => sdk.read_switches_after_refusal(error).await,
            Ok(VerifiedWait::Refusal { error, .. }) => {
                sdk.read_switches_after_refusal(&Error::from((**error).clone()))
                    .await
            }
            _ => {}
        }
        result
    }
}

#[cfg(test)]
mod address_nonce_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use dapi_grpc::mock::Mockable;
    use dapi_grpc::tonic::Status;
    use dpp::consensus::signature::IdentityNotFoundError;
    #[cfg(feature = "mocks")]
    use dpp::consensus::{basic::BasicError, ConsensusError};
    use dpp::prelude::Identifier;
    use dpp::state_transition::batch_transition::document_base_transition::v0::DocumentBaseTransitionV0;
    use dpp::state_transition::batch_transition::document_create_transition::DocumentCreateTransitionV0;
    use dpp::state_transition::batch_transition::document_replace_transition::DocumentReplaceTransitionV0;
    use dpp::state_transition::batch_transition::BatchTransition;
    use dpp::state_transition::batch_transition::{BatchTransitionV0, BatchTransitionV1};
    #[cfg(feature = "mocks")]
    use dpp::version::PlatformVersion;
    use dpp::ProtocolError;
    use rs_dapi_client::transport::{
        AppliedRequestSettings, BoxFuture, RequestErrorClassification, TransportClient,
        TransportError, TransportRequest,
    };
    use rs_dapi_client::{ConnectionPool, DapiClient, DapiClientError, DapiRequestExecutor, Uri};
    use std::collections::VecDeque;
    use std::future::ready;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    #[tokio::test]
    async fn should_wait_for_verified_result_after_ambiguous_broadcast() {
        let errors = [
            Error::AlreadyExists("tx already exists in cache".into()),
            Error::TimeoutReached(Duration::from_secs(10), "lost acknowledgement".into()),
            Error::DapiClientError(DapiClientError::Transport(TransportError::Grpc(
                Status::deadline_exceeded("relay timed out"),
            ))),
            Error::NoAvailableAddressesToRetry(Box::new(Error::AlreadyExists("cached".into()))),
        ];
        for error in errors {
            let result =
                wait_after_broadcast(Err(error.into_unconfirmed()), async { Ok(42) }).await;
            assert_eq!(result.expect("verified wait result"), 42);
        }
    }

    #[tokio::test]
    async fn should_wait_after_dapi_confirmation_timeout_including_retry_wrappers() {
        let timeout = || {
            TransportError::Grpc(Status::resource_exhausted(
                "broadcasting state transition is timed out",
            ))
        };
        for error in [
            Error::DapiClientError(DapiClientError::Transport(timeout())),
            Error::DapiClientError(DapiClientError::NoAvailableAddressesToRetry(Box::new(
                timeout(),
            ))),
            Error::NoAvailableAddressesToRetry(Box::new(Error::DapiClientError(
                DapiClientError::Transport(timeout()),
            ))),
            Error::NoAvailableAddressesToRetry(Box::new(Error::DapiClientError(
                DapiClientError::NoAvailableAddressesToRetry(Box::new(timeout())),
            ))),
        ] {
            assert_eq!(
                wait_after_broadcast(Err(error.into_unconfirmed()), async { Ok(42) })
                    .await
                    .unwrap(),
                42
            );
        }
    }

    #[tokio::test]
    async fn should_not_wait_after_other_resource_exhausted_refusals() {
        for message in [
            "mempool is full",
            "tenderdash is not responding: too many requests",
            "rate limited",
        ] {
            let error = Error::NoAvailableAddressesToRetry(Box::new(Error::DapiClientError(
                DapiClientError::NoAvailableAddressesToRetry(Box::new(TransportError::Grpc(
                    Status::resource_exhausted(message),
                ))),
            )));
            let expected = error.to_string();
            let result: Result<(), Error> = wait_after_broadcast(Err(error), async {
                panic!("a definite capacity refusal must not poll the result wait")
            })
            .await;
            assert_eq!(result.unwrap_err().to_string(), expected);
        }
    }

    #[tokio::test]
    async fn should_never_substitute_cache_hit_for_a_valid_proof() {
        for wait_error in [
            Error::InvalidProvedResponse("bad signature".into()),
            Error::ExecutionNotProved("affected-state snapshot only".into()),
            Error::TimeoutReached(Duration::from_secs(10), "no verified result".into()),
        ] {
            let expected = format!("state transition outcome is unconfirmed: a node accepted it or may have received it; reconcile the original operation before submitting a replacement; last error: {wait_error}");
            let result: Result<(), Error> = wait_after_broadcast(
                Err(Error::AlreadyExists("tx already exists in cache".into())),
                async { Err(wait_error) },
            )
            .await;
            assert_eq!(
                result.expect_err("proof is still mandatory").to_string(),
                expected
            );
        }
    }

    #[tokio::test]
    async fn should_not_poll_result_wait_after_definite_broadcast_rejection() {
        for error in [
            missing_owner(owner_id()),
            Error::DapiClientError(DapiClientError::NoAvailableAddresses),
            Error::DapiClientError(DapiClientError::Transport(TransportError::Grpc(
                Status::invalid_argument("invalid transition"),
            ))),
        ] {
            let expected = error.to_string();
            let result: Result<(), Error> = wait_after_broadcast(Err(error), async {
                panic!("a definitive rejection must not poll the wait future")
            })
            .await;
            assert_eq!(
                result.expect_err("original rejection").to_string(),
                expected
            );
        }
    }

    #[tokio::test]
    async fn should_return_failed_precondition_without_polling_result_wait() {
        for message in [
            "not accepted: another state transition with the same unique identifier, such as the same identity nonce, is already pending on this node; check the result of the earlier submission before retrying",
            "not accepted: verification for this identity nonce started on this node recently; check the result of the earlier submission and retry after 42 seconds if it did not succeed",
        ] {
            let error = Error::DapiClientError(DapiClientError::Transport(TransportError::Grpc(
                Status::failed_precondition(message),
            )));
            let expected = error.to_string();
            let result: Result<(), Error> = wait_after_broadcast(Err(error), async {
                panic!("a lone FailedPrecondition refusal must not poll the wait future")
            })
            .await;
            assert_eq!(
                result.expect_err("FailedPrecondition returned as is").to_string(),
                expected
            );
        }
    }

    #[tokio::test]
    async fn should_wait_for_original_hash_after_uncertain_attempt_then_failed_precondition() {
        struct DummyClient;

        impl TransportClient for DummyClient {
            fn with_uri(_uri: Uri, _pool: &ConnectionPool) -> Result<Self, TransportError> {
                Ok(Self)
            }

            fn with_uri_and_settings(
                _uri: Uri,
                _settings: &AppliedRequestSettings,
                _pool: &ConnectionPool,
            ) -> Result<Self, TransportError> {
                Ok(Self)
            }
        }

        #[derive(Clone, Debug)]
        struct ScriptedBroadcast {
            outcomes:
                Arc<Mutex<VecDeque<Result<BroadcastStateTransitionResponse, TransportError>>>>,
        }

        impl Mockable for ScriptedBroadcast {}

        impl TransportRequest for ScriptedBroadcast {
            type Client = DummyClient;
            type Response = BroadcastStateTransitionResponse;
            const SETTINGS_OVERRIDES: RequestSettings = RequestSettings::default();

            fn method_name(&self) -> &'static str {
                "broadcast_state_transition"
            }

            fn classify_error(&self, error: &TransportError) -> RequestErrorClassification {
                BroadcastStateTransitionRequest::default().classify_error(error)
            }

            fn execute_transport<'c>(
                self,
                _client: &'c mut Self::Client,
                _settings: &AppliedRequestSettings,
            ) -> BoxFuture<'c, Result<Self::Response, TransportError>> {
                let outcome = self
                    .outcomes
                    .lock()
                    .expect("outcomes lock")
                    .pop_front()
                    .expect("scripted broadcast outcome");
                Box::pin(ready(outcome))
            }
        }

        for refusal_message in [
            "not accepted: another state transition with the same unique identifier, such as the same identity nonce, is already pending on this node; check the result of the earlier submission before retrying",
            "not accepted: verification for this identity nonce started on this node recently; check the result of the earlier submission and retry after 42 seconds if it did not succeed",
        ] {
            let client = DapiClient::new(addresses(), RequestSettings::default());
            let scripted = ScriptedBroadcast {
                outcomes: Arc::new(Mutex::new(VecDeque::from([
                    Err(TransportError::Grpc(Status::deadline_exceeded(
                        "node A timed out",
                    ))),
                    Err(TransportError::Grpc(Status::failed_precondition(
                        refusal_message,
                    ))),
                ]))),
            };
            let execution_result = client
                .execute(
                    scripted,
                    RequestSettings {
                        retries: Some(3),
                        ..Default::default()
                    },
                )
                .await
                .inner_into();

            let exec_err = execution_result
                .as_ref()
                .expect_err("second attempt refused after first timed out");
            assert!(
                exec_err.is_possibly_accepted(),
                "earlier uncertain attempt must keep possibly_accepted set"
            );
            assert_eq!(exec_err.retries, 1);

            let broadcast_err = finish_broadcast(execution_result)
                .expect_err("finish_broadcast must preserve unconfirmed status");
            assert!(
                matches!(broadcast_err, Error::StateTransitionResultUnconfirmed(_)),
                "expected StateTransitionResultUnconfirmed, got: {broadcast_err:?}"
            );

            let mut waited_for_original = false;
            let waited = wait_after_broadcast(Err(broadcast_err), async {
                waited_for_original = true;
                Ok::<_, Error>("original-hash-result")
            })
            .await
            .expect("wait_after_broadcast must wait for the original hash");
            assert!(waited_for_original);
            assert_eq!(waited, "original-hash-result");
        }
    }

    fn owner_id() -> Identifier {
        Identifier::from([1; 32])
    }

    pub(super) fn document_create(contract_id: Identifier, document_type: &str) -> StateTransition {
        StateTransition::Batch(
            BatchTransitionV0 {
                owner_id: owner_id(),
                transitions: vec![DocumentTransition::Create(
                    DocumentCreateTransitionV0 {
                        base: DocumentBaseTransitionV0 {
                            id: Identifier::from([2; 32]),
                            identity_contract_nonce: 17,
                            document_type_name: document_type.to_string(),
                            data_contract_id: contract_id,
                        }
                        .into(),
                        entropy: [3; 32],
                        ..Default::default()
                    }
                    .into(),
                )],
                signature: vec![4; 65].into(),
                ..Default::default()
            }
            .into(),
        )
    }

    fn missing_owner(id: Identifier) -> Error {
        Error::Protocol(ProtocolError::ConsensusError(Box::new(
            IdentityNotFoundError::new(id).into(),
        )))
    }

    fn addresses() -> AddressList {
        "http://127.0.0.1:3001,http://127.0.0.1:3002,http://127.0.0.1:3003,http://127.0.0.1:3004"
            .parse()
            .expect("valid addresses")
    }

    /// A transition over `max_state_transition_size` is refused with the
    /// typed size error before any node is asked, instead of DAPI's untyped
    /// refusal.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_refuse_an_oversized_transition_before_dispatch() {
        let max_size = PlatformVersion::latest()
            .system_limits
            .max_state_transition_size as usize;
        let mut transition = document_create(Identifier::from([5; 32]), "note");
        assert!(transition.set_signature(vec![4; max_size].into()));
        let sdk = Sdk::new_mock();
        let request = TransitionSubmission::for_legacy_wait(&transition).unwrap();
        let error = transition
            .broadcast(&sdk, None)
            .await
            .expect_err("an oversized transition is refused");

        let dapi = sdk.mock_dapi().lock().await;
        assert_eq!(dapi.request_count(request.request()), 0, "nothing is sent");
        assert!(
            matches!(
                &error,
                Error::Protocol(ProtocolError::ConsensusError(e)) if matches!(
                    e.as_ref(),
                    ConsensusError::BasicError(BasicError::StateTransitionMaxSizeExceededError(_))
                )
            ),
            "unexpected error: {:?}",
            error
        );
    }

    #[tokio::test]
    async fn should_preserve_timeouts_without_overriding_zero_retries() {
        let transition = document_create(SystemDataContract::DPNS.id(), "domain");
        let timeouts = [
            Error::TimeoutReached(Duration::from_secs(10), "broadcast timed out".to_string()),
            Error::from(DapiClientError::Transport(TransportError::Grpc(
                Status::deadline_exceeded("broadcast timed out"),
            ))),
        ];
        for timeout in timeouts {
            let expected = timeout.to_string();
            let addresses = addresses();
            let mut timeout = Some(timeout);
            let mut attempts = 0;
            let error = broadcast_with_retries(
                &TransitionSubmission::for_legacy_wait(&transition).unwrap(),
                &addresses,
                RequestSettings {
                    retries: Some(0),
                    ..Default::default()
                },
                |_, _| {
                    attempts += 1;
                    ready(Err(ExecutionError {
                        possibly_accepted: false,
                        inner: timeout.take().expect("zero retries permits only one send"),
                        address: addresses.get_live_addresses().into_iter().next(),
                        retries: 0,
                    }))
                },
            )
            .await
            .expect_err("ambiguous timeout is returned under the existing retry budget");
            assert_eq!(attempts, 1);
            assert_eq!(error.inner.to_string(), expected);
        }
    }

    #[test_case::test_case(None, 3)]
    #[test_case::test_case(Some(0), 1)]
    #[test_case::test_case(Some(1), 2)]
    #[test_case::test_case(Some(9), 3)]
    #[tokio::test]
    async fn should_bound_dpns_broadcast_attempts(retries: Option<usize>, expected: usize) {
        let transition = document_create(SystemDataContract::DPNS.id(), "preorder");
        let addresses = addresses();
        let mut attempts = 0;
        let error = broadcast_with_retries(
            &TransitionSubmission::for_legacy_wait(&transition).unwrap(),
            &addresses,
            RequestSettings {
                retries,
                ..Default::default()
            },
            |_, settings| {
                attempts += 1;
                assert_eq!(settings.retries, Some(expected - attempts));
                ready(Err(ExecutionError {
                    possibly_accepted: true,
                    inner: Error::TimeoutReached(Duration::from_secs(1), "lost".into()),
                    address: addresses.get_live_addresses().into_iter().next(),
                    retries: 0,
                }))
            },
        )
        .await
        .expect_err("all attempts lose their response");
        assert_eq!(attempts, expected);
        assert_eq!(error.retries, expected);
        assert!(error.is_possibly_accepted());
        assert_eq!(addresses.get_live_addresses().len(), 4 - expected);
    }

    #[tokio::test]
    async fn should_count_lower_level_attempts_in_dpns_budget() {
        let transition = document_create(SystemDataContract::DPNS.id(), "domain");
        let addresses = addresses();
        let mut attempts = 0;
        let error = broadcast_with_retries(
            &TransitionSubmission::for_legacy_wait(&transition).unwrap(),
            &addresses,
            RequestSettings::default(),
            |_, settings| {
                attempts += 1;
                assert_eq!(settings.retries, Some(2));
                ready(Err(ExecutionError {
                    possibly_accepted: true,
                    inner: Error::TimeoutReached(Duration::from_secs(1), "lost response".into()),
                    address: addresses.get_live_addresses().into_iter().next(),
                    retries: 2,
                }))
            },
        )
        .await
        .expect_err("lower layer already consumed all three sends");
        assert_eq!(attempts, 1);
        assert_eq!(error.retries, 3);
    }

    #[test_case::test_case(false, true)]
    #[test_case::test_case(true, false)]
    #[test_case::test_case(true, true)]
    #[tokio::test]
    async fn should_stop_on_concrete_rejection_regardless_of_node_failover_settings(
        ban: bool,
        known_address: bool,
    ) {
        let transition = document_create(SystemDataContract::DPNS.id(), "domain");
        let addresses: AddressList = "http://127.0.0.1:3001".parse().unwrap();
        let address = addresses.get_live_addresses()[0].clone();
        let mut attempts = 0;
        let error = broadcast_with_retries(
            &TransitionSubmission::for_legacy_wait(&transition).unwrap(),
            &addresses,
            RequestSettings {
                ban_failed_address: Some(ban),
                ..Default::default()
            },
            |_, _| {
                attempts += 1;
                ready(Err(ExecutionError {
                    possibly_accepted: false,
                    inner: missing_owner(owner_id()),
                    address: known_address.then(|| address.clone()),
                    retries: 0,
                }))
            },
        )
        .await
        .expect_err("concrete refusal ends sending");
        assert_eq!(attempts, 1);
        assert_eq!(
            error.inner.to_string(),
            missing_owner(owner_id()).to_string()
        );
        assert_eq!(addresses.get_live_addresses().len(), 1);
    }

    #[tokio::test]
    async fn should_not_retry_unrelated_or_wait_phase_rejections() {
        let dpns = SystemDataContract::DPNS.id();
        let cases = [
            (
                document_create(Identifier::from([9; 32]), "preorder"),
                missing_owner(owner_id()),
            ),
            (document_create(dpns, "other"), missing_owner(owner_id())),
            (
                document_create(dpns, "domain"),
                missing_owner(Identifier::from([9; 32])),
            ),
            (
                document_create(dpns, "domain"),
                Error::AlreadyExists("already in mempool".into()),
            ),
            (
                document_create(dpns, "domain"),
                Error::Generic("Identity not found".into()),
            ),
            (
                document_create(dpns, "domain"),
                Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
                    code: 20000,
                    message: "Identity not found".into(),
                    cause: Some(IdentityNotFoundError::new(owner_id()).into()),
                }),
            ),
        ];
        for (transition, error) in cases {
            let addresses = addresses();
            let mut error = Some(error);
            let mut attempts = 0;
            broadcast_with_retries(
                &TransitionSubmission::for_legacy_wait(&transition).unwrap(),
                &addresses,
                RequestSettings::default(),
                |_, _| {
                    attempts += 1;
                    ready(Err(ExecutionError {
                        possibly_accepted: false,
                        inner: error
                            .take()
                            .expect("unrelated rejection must not be retried"),
                        address: addresses.get_live_addresses().into_iter().next(),
                        retries: 0,
                    }))
                },
            )
            .await
            .expect_err("rejection is returned unchanged");
            assert_eq!(attempts, 1);
            assert_eq!(addresses.get_live_addresses().len(), 4);
        }
    }

    #[test]
    fn should_exclude_multi_document_batches_and_non_create_actions() {
        let StateTransition::Batch(mut batch) =
            document_create(SystemDataContract::DPNS.id(), "domain")
        else {
            unreachable!();
        };
        let BatchTransition::V0(ref mut v0) = batch else {
            unreachable!();
        };
        v0.transitions.push(v0.transitions[0].clone());
        assert!(dpns_registration_document_type(&StateTransition::Batch(batch)).is_none());

        let transition = StateTransition::Batch(
            BatchTransitionV0 {
                owner_id: owner_id(),
                transitions: vec![DocumentTransition::Replace(
                    DocumentReplaceTransitionV0::default().into(),
                )],
                ..Default::default()
            }
            .into(),
        );
        assert!(dpns_registration_document_type(&transition).is_none());
    }

    #[test]
    fn should_use_legacy_wait_v1_only_for_multi_item_batches_with_proof_support() {
        let item = DocumentTransition::Create(DocumentCreateTransitionV0::default().into());
        for count in [1, 2] {
            let transition = StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
                transitions: vec![item.clone().into(); count],
                ..Default::default()
            }));
            for slot in [None, Some(0)] {
                let mut version = PlatformVersion::latest().clone();
                version.drive.methods.prove.prove_batch_state_transition = slot;
                assert_eq!(use_batch_wait_v1(&transition, &version), slot.is_some());
                assert_eq!(
                    use_legacy_wait_v1(&transition, &version),
                    count == 2 && slot.is_some()
                );
            }
        }
    }

    #[test]
    fn strict_wait_rejects_affected_state_outcomes() {
        let snapshot =
            StateTransitionProofResult::VerifiedTokenBalanceAbsence(Identifier::from([1u8; 32]));
        let err = require_execution_proved(StateTransitionProofOutcome::affected_state(snapshot))
            .expect_err("affected-state outcomes must be rejected by the strict wait");
        assert!(matches!(err, Error::ExecutionNotProved(_)));

        let proved =
            StateTransitionProofResult::VerifiedTokenBalanceAbsence(Identifier::from([1u8; 32]));
        require_execution_proved(StateTransitionProofOutcome::execution_proved(proved))
            .expect("execution-proved outcomes must pass the strict wait");
    }

    /// The outcome an erase produces, run through both gates. A transition
    /// family the classifier reports as affected state cannot use the strict
    /// wait: its own valid proof would come back as an error.
    #[test]
    fn should_accept_affected_state_while_the_strict_wait_refuses_it() {
        use std::collections::BTreeMap;

        let erased = || {
            StateTransitionProofResult::VerifiedDocuments(BTreeMap::from([(
                Identifier::from([9u8; 32]),
                None,
            )]))
        };

        let err = require_execution_proved(StateTransitionProofOutcome::affected_state(erased()))
            .expect_err("the strict wait must refuse an erase's own outcome");
        assert!(matches!(err, Error::ExecutionNotProved(_)));

        let result = accept_affected_state(StateTransitionProofOutcome::affected_state(erased()));
        let StateTransitionProofResult::VerifiedDocuments(documents) = result else {
            panic!("the affected-state wait must return the document observation");
        };
        assert_eq!(documents.len(), 1);
        assert_eq!(documents.get(&Identifier::from([9u8; 32])), Some(&None));
    }
}

#[cfg(test)]
mod transition_protocol_requirement_tests {
    use super::*;
    #[cfg(feature = "mocks")]
    use crate::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
    #[cfg(feature = "mocks")]
    use crate::SdkBuilder;
    use dpp::platform_value::{BinaryData, Identifier};
    use dpp::shielded::SerializedAction;
    use dpp::state_transition::private_document_create_from_shielded_pool_transition::v0::PrivateDocumentCreateFromShieldedPoolTransitionV0;
    use dpp::state_transition::private_document_create_from_shielded_pool_transition::v1::PrivateDocumentCreateFromShieldedPoolTransitionV1;
    use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
    #[cfg(feature = "mocks")]
    use dpp::version::PlatformVersion;

    fn action() -> SerializedAction {
        SerializedAction {
            nullifier: [1; 32],
            rk: [2; 32],
            cmx: [3; 32],
            encrypted_note: vec![4; 216],
            cv_net: [5; 32],
            spend_auth_sig: [6; 64],
        }
    }

    /// A private document create of version 0 is broadcast from protocol version 15, and one
    /// of version 1, which names a bucket, from 16, bucket 0 included: a node before 16
    /// refuses it, so the SDK refuses to send it there.
    #[test]
    fn should_require_protocol_16_for_a_private_create_naming_a_bucket() {
        let v0 = StateTransition::PrivateDocumentCreateFromShieldedPool(
            PrivateDocumentCreateFromShieldedPoolTransition::V0(
                PrivateDocumentCreateFromShieldedPoolTransitionV0 {
                    data_contract_id: Identifier::from([2; 32]),
                    document_type_name: "secret".to_string(),
                    entries: vec![BinaryData::new(vec![7; 64])],
                    actions: vec![action()],
                    value_balance: 1_000,
                    anchor: [8; 32],
                    proof: vec![9; 100],
                    binding_signature: [10; 64],
                },
            ),
        );
        let v1 = StateTransition::PrivateDocumentCreateFromShieldedPool(
            PrivateDocumentCreateFromShieldedPoolTransition::V1(
                PrivateDocumentCreateFromShieldedPoolTransitionV1 {
                    data_contract_id: Identifier::from([2; 32]),
                    document_type_name: "secret".to_string(),
                    bucket: 0,
                    entries: vec![BinaryData::new(vec![7; 64])],
                    actions: vec![action()],
                    value_balance: 1_000,
                    anchor: [8; 32],
                    proof: vec![9; 100],
                    binding_signature: [10; 64],
                },
            ),
        );
        assert_eq!(
            transition_protocol_requirement(&v0).map(|requirement| requirement.protocol_version),
            Some(15)
        );
        assert_eq!(
            transition_protocol_requirement(&v1).map(|requirement| requirement.protocol_version),
            Some(16)
        );
    }

    /// A request built outside `submit`, as identity create builds its own, still passes the
    /// network gate: on a network that does not serve the kind it is refused before any node
    /// is asked.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_check_the_network_before_sending_a_prepared_request() {
        let transition = StateTransition::PrivateDocumentCreateFromShieldedPool(
            PrivateDocumentCreateFromShieldedPoolTransition::V0(
                PrivateDocumentCreateFromShieldedPoolTransitionV0 {
                    data_contract_id: Identifier::from([2; 32]),
                    document_type_name: "secret".to_string(),
                    entries: vec![BinaryData::new(vec![7; 64])],
                    actions: vec![action()],
                    value_balance: 1_000,
                    anchor: [8; 32],
                    proof: vec![9; 100],
                    binding_signature: [10; 64],
                },
            ),
        );
        let request = transition
            .broadcast_request_for_state_transition()
            .expect("a request");
        let sdk: Sdk = SdkBuilder::new_mock()
            .with_version(PlatformVersion::get(14).expect("protocol version 14"))
            .build()
            .expect("a mock sdk")
            .with_protocol_gate_enforced();

        let error =
            match TransitionSubmission::submit_request(&transition, request.clone(), &sdk, None)
                .await
            {
                Ok((_, broadcast)) => {
                    panic!("expected a refusal before sending, got {broadcast:?}")
                }
                Err(error) => error,
            };

        assert!(
            matches!(
                &error,
                Error::ProtocolVersionNotActive {
                    method: BROADCAST_STATE_TRANSITION_METHOD,
                    required: 15,
                    ..
                }
            ),
            "{error:?}"
        );
        assert_eq!(
            sdk.mock_dapi().lock().await.request_count(&request),
            0,
            "nothing is sent"
        );
    }
}
