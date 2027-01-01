use super::block_proof::{build_block_proof, transaction_hashes, transaction_proofs_with_hashes};
use super::get_blocks::held_block_results;
use super::run_holding_permit;
use crate::clients::drive_client::DriveChannel;
use crate::clients::tenderdash_client::{BlockBatchEntry, TxResponse, is_missing_from_index};
use crate::clients::tenderdash_websocket::TransactionBytes;
use crate::clients::{TransactionEvent, TransactionResult};
use crate::error::{DAPIResult, DapiError};
use crate::server::grpc::IngressDeadline;
use crate::services::platform_service::error_mapping::{
    AbciErrorInfo, base64_decode, decode_abci_error_info,
};
use crate::services::platform_service::{PlatformServiceImpl, TenderdashStatus};
use crate::services::streaming_service::FilterType;
use base64::Engine;
use dapi_grpc::drive::v0::drive_internal_client::DriveInternalClient;
use dapi_grpc::drive::v0::{
    GetStateTransitionExecutionProofRequest, GetStateTransitionExecutionProofResponse,
    RegisterStateTransitionExecutionProofRequest, UnregisterStateTransitionExecutionProofRequest,
};
use dapi_grpc::platform::v0::get_identity_balance_request::GetIdentityBalanceRequestV0;
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::wait_for_state_transition_result_response_v0::Result as V0Result;
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::wait_for_state_transition_result_response_v1::{
    Result as V1Result, TransactionReceipt,
};
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
    StateAfterBlock, StateBeforeBlock, SuccessWithOwnerBalance,
    wait_for_state_transition_result_response_v0, wait_for_state_transition_result_response_v1,
};
use dapi_grpc::platform::v0::{
    GetIdentityBalanceRequest, Proof, ResponseMetadata, WaitForStateTransitionResultRequest,
    WaitForStateTransitionResultResponse, get_identity_balance_request,
    get_identity_balance_response, wait_for_state_transition_result_request,
    wait_for_state_transition_result_response,
};
use dapi_grpc::tonic::{Code, Request, Response, Status};
use dpp::prelude::Identifier;
use dpp::state_transition::StateTransition;
use dpp::util::hash::hash_single;
use dpp::version::PlatformVersion;
use drive_proof_verifier::block_proof::{
    check_block_of_state_proof, check_block_of_state_proofs, proof_parts,
};
use drive_proof_verifier::state_transition_may_have_merged_proof;
use std::collections::hash_map::RandomState;
use std::fmt::Display;
use std::hash::{BuildHasher, Hasher};
use std::mem;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::runtime::Handle;
use tokio::sync::OwnedSemaphorePermit;
use tokio::time::{Instant, timeout, timeout_at};
use tracing::{Instrument, debug, trace};

const STATE_TRANSITION_HASH_SIZE: usize = 32;

/// How long a wait leaves before it repeats a transaction lookup that Tenderdash failed, the
/// first time. The delay doubles after each lookup that fails again, up to
/// [`TX_LOOKUP_MAX_RETRY_DELAY`].
const TX_LOOKUP_RETRY_DELAY: Duration = Duration::from_millis(500);

/// The longest a wait leaves between two transaction lookups that Tenderdash failed.
const TX_LOOKUP_MAX_RETRY_DELAY: Duration = Duration::from_secs(8);

/// Spreads the lookups of all waits that learn of lost events at the same moment over half a
/// second.
fn lookup_spread(state_transition_hash: &[u8]) -> Duration {
    let first_byte = state_transition_hash.first().copied().unwrap_or_default();
    Duration::from_millis(2 * u64::from(first_byte))
}

impl PlatformServiceImpl {
    /// Wait for a state transition result by subscribing to platform events and returning proofs when requested.
    pub async fn wait_for_state_transition_result_impl(
        &self,
        request: Request<WaitForStateTransitionResultRequest>,
    ) -> Result<Response<WaitForStateTransitionResultResponse>, DapiError> {
        // Neither /tx nor the WebSocket event carries a header. Only a successful
        // execution reaches the decoder, so use the newest supported split codec
        // here. Drive applies the active rules when it serves the proof.
        self.wait_for_result(request, PlatformVersion::latest())
            .await
    }

    async fn wait_for_result(
        &self,
        request: Request<WaitForStateTransitionResultRequest>,
        platform_version: &PlatformVersion,
    ) -> Result<Response<WaitForStateTransitionResultResponse>, DapiError> {
        // Optional calls to Drive and Tenderdash end by this instant, so that the answer leaves before the
        // ingress layer cuts the call off. The wait itself keeps its own timeout: a call cut
        // off there ends with the transport's DEADLINE_EXCEEDED, which clients retry.
        let ingress_deadline = request
            .extensions()
            .get::<IngressDeadline>()
            .map(|deadline| deadline.0);
        let inner = request.into_inner();
        let (state_transition_hash, options) = match inner.version {
            Some(wait_for_state_transition_result_request::Version::V0(v0)) => (
                v0.state_transition_hash,
                WaitOptions {
                    version: WaitResponseVersion::V0,
                    prove: v0.prove,
                    request_user_balance: v0.request_user_balance,
                    prove_state_before_block: v0.prove && v0.prove_state_before_block,
                    platform_version,
                },
            ),
            Some(wait_for_state_transition_result_request::Version::V1(v1)) => (
                v1.state_transition_hash,
                WaitOptions {
                    version: WaitResponseVersion::V1,
                    prove: v1.prove,
                    request_user_balance: v1.request_user_balance,
                    prove_state_before_block: v1.prove && v1.prove_state_before_block,
                    platform_version,
                },
            ),
            None => {
                return Err(DapiError::InvalidArgument(
                    "wait_for_state_transition_result request must have v0 or v1".to_string(),
                ));
            }
        };

        // Validate state transition hash
        validate_state_transition_hash(&state_transition_hash)?;

        let _wait_permit = self
            .state_transition_wait_permits
            .clone()
            .try_acquire_owned()
            .map_err(|_| {
                DapiError::ResourceExhausted(
                    "too many pending state transition result waits".to_string(),
                )
            })?;

        // Convert hash to commonly used representations
        let hash_hex = hex::encode_upper(&state_transition_hash);
        let hash_base64 = base64::prelude::BASE64_STANDARD.encode(&state_transition_hash);

        let span = tracing::trace_span!("wait_for_state_transition_result", tx = %hash_hex);

        let wait_timeout = Duration::from_millis(self.config.dapi.state_transition_wait_timeout);

        async move {
            trace!("waitForStateTransitionResult called for hash: {}", hash_hex);

            // Check if WebSocket is connected
            if !self.websocket_client.is_connected() {
                return Err(DapiError::Unavailable(
                    "Tenderdash is not available".to_string(),
                ));
            }

            // From before the subscription on, so that no gap in the events goes unnoticed
            let mut lost_events = self.websocket_client.lost_events();

            // RACE-FREE IMPLEMENTATION: Subscribe via subscription manager BEFORE checking existing state
            trace!(
                "Subscribing (manager) to platform tx for hash: {}",
                hash_hex
            );
            let sub_handle = self
                .subscriber_manager
                .add_subscription(FilterType::PlatformTxId(hash_hex.clone()))
                .await;

            // An event that came before the subscription does not come again, and Tenderdash can
            // send it before its index holds the transaction. The event itself is still kept
            // then, and answers this wait as it would have answered an earlier one.
            if let Some(event) = self.websocket_client.newest_block_event(&hash_hex) {
                debug!(tx = hash_hex, "Transaction event already received, returning it");
                let work_deadline =
                    optional_work_deadline(Instant::now() + wait_timeout, ingress_deadline);
                return self
                    .build_response_from_event(event, &state_transition_hash, options, work_deadline)
                    .await;
            }

            // Check if transaction already exists (after subscription is active). A wait that asks
            // for the state before the block registers with Drive at the same time: that state
            // can only be proved before the block is finalized, which can happen during the
            // lookup. The registration lasts as long as this wait: dropping it, whichever way
            // the wait ends, a client hanging up included, releases it, also while its call to
            // Drive is still on its way.
            trace!("Checking existing transaction for hash: {}", hash_hex);
            let registration_deadline =
                optional_work_deadline(Instant::now() + wait_timeout, ingress_deadline);
            let mut register = Box::pin(async {
                if options.prove_state_before_block {
                    self.register_state_transition_execution_proof(
                        &state_transition_hash,
                        registration_deadline,
                    )
                    .await
                } else {
                    None
                }
            });
            let mut lookup = Box::pin(self.tenderdash_client.tx(hash_base64.clone()));
            let mut registered = None;
            let lookup = loop {
                tokio::select! {
                    found = &mut lookup => break found,
                    registration = &mut register, if registered.is_none() => {
                        registered = Some(registration);
                    }
                }
            };
            let lookup_answered = match lookup {
                Ok(tx) => {
                    // Its block is finalized already, so the registration has nothing left to
                    // do: it ends here, whether it is held or its call is still on its way
                    drop(registered);
                    drop(register);
                    debug!(tx = hash_hex, "Transaction already exists, returning it");
                    let work_deadline =
                        optional_work_deadline(Instant::now() + wait_timeout, ingress_deadline);
                    return self
                        .build_response_from_event(indexed_event(tx), &state_transition_hash, options, work_deadline)
                        .await;
                }
                Err(error) if is_missing_from_index(&error) => {
                    debug!(?error, "Transaction not found, will wait for future events");
                    true
                }
                Err(error) => {
                    debug!(
                        ?error,
                        "Transaction lookup failed, will repeat it while waiting for events"
                    );
                    false
                }
            };

            // The wait's own timeout starts once the lookup is done, as it always has, and the
            // optional pair lookup also ends before the ingress layer cuts the call off. A
            // registration still on its way finishes within that time, not on top of it.
            let deadline = Instant::now() + wait_timeout;
            let work_deadline = optional_work_deadline(deadline, ingress_deadline);
            let timeout_duration = wait_timeout;
            let _execution_proof_registration = match registered {
                Some(registration) => registration,
                None => register.await,
            };

            trace!(
                "Waiting for transaction event with timeout: {:?}",
                timeout_duration
            );

            // Only an answer that the index does not hold the hash says the event of the
            // transaction is still to come: had it come before this wait subscribed, it would
            // have been found kept above, or the index would hold the transaction by now (see
            // `TenderdashWebSocketClient::newest_block_event`). A lookup that failed any other
            // way says nothing: the transaction can be in a block already, and then its event
            // does not come again. Such a lookup is repeated while the wait goes on, until
            // Tenderdash answers one. Once events may have got lost, no answer but the
            // transaction itself ends the lookups: its event may never come.
            let lookup_again = async {
                let mut delay = TX_LOOKUP_RETRY_DELAY;
                let mut event_will_come = lookup_answered;
                let mut event_may_be_lost = false;
                loop {
                    if event_will_come && !event_may_be_lost {
                        lost_events.possible().await;
                        event_may_be_lost = true;
                        delay = TX_LOOKUP_RETRY_DELAY + lookup_spread(&state_transition_hash);
                    }
                    tokio::time::sleep(delay).await;
                    match self.tenderdash_client.tx(hash_base64.clone()).await {
                        Ok(tx) => break tx,
                        Err(error) if is_missing_from_index(&error) => event_will_come = true,
                        Err(error) => debug!(?error, "Transaction lookup failed again"),
                    }
                    delay = (delay * 2).min(TX_LOOKUP_MAX_RETRY_DELAY);
                }
            };
            tokio::pin!(lookup_again);

            // Filter events to find our specific transaction
            timeout_at(deadline, async {
                loop {
                    let result = tokio::select! {
                        result = sub_handle.recv() => result,
                        tx = &mut lookup_again => {
                            debug!(
                                tx = hash_hex,
                                "Transaction found by a repeated lookup, returning it"
                            );
                            return self
                                .build_response_from_event(indexed_event(tx), &state_transition_hash, options, work_deadline)
                                .await;
                        }
                    };
                    match result {
                        Some(crate::services::streaming_service::StreamingEvent::PlatformTx { event }) => {
                            debug!(tx = hash_hex, "Received matching transaction event");
                            return self
                                .build_response_from_event(
                                    event,
                                    &state_transition_hash,
                                    options,
                                    work_deadline,
                                )
                                .await;
                        }
                        Some(message) => {
                            // Ignore other message types
                            trace!(
                                ?message,
                                "Received non-matching message, ignoring; this should not happen due to filtering"
                            );
                            continue;
                        }
                        None => {
                            debug!("Platform tx subscription channel closed unexpectedly");
                            return Err(DapiError::Unavailable(
                                "Platform tx subscription channel closed unexpectedly".to_string(),
                            ));
                        }
                    }
                }
            })
            .await
            .map_err(|msg| DapiError::Timeout(msg.to_string()))
            .inspect_err(|e| {
                tracing::debug!(
                    error = %e,
                    tx = %hash_hex,
                    "wait_for_state_transition_result: timed out"
                );
            })?
        }
        .instrument(span)
        .await
    }

    /// Indexed transactions and live events carry the same height and ABCI result.
    async fn build_response_from_event(
        &self,
        event: TransactionEvent,
        requested_hash: &[u8],
        options: WaitOptions<'_>,
        deadline: Instant,
    ) -> DAPIResult<Response<WaitForStateTransitionResultResponse>> {
        let height = event.height;
        let (mut response, code) = match event.result {
            TransactionResult::Success => {
                let answer = self
                    .build_success_response(event.tx, options, height, Some(deadline))
                    .await?;
                (answer, 0)
            }
            TransactionResult::Error { code, info, data } => {
                let abci_info = if info.is_empty() {
                    AbciErrorInfo::default()
                } else {
                    decode_abci_error_info(&info)
                };
                let error = TenderdashStatus::with_item_index(
                    i64::from(code),
                    data.or(abci_info.message),
                    abci_info.consensus_error,
                    abci_info.item_index,
                );
                (error_to_wait_response(error, options.version), code)
            }
        };

        // The prove flag selects a state proof. The receipt concerns inclusion,
        // including a paid refusal or a wait that requested no state proof.
        let receipt = if height > 0 && answer_takes_receipt(response.get_ref(), options, code) {
            self.wait_receipt(height, requested_hash, code, deadline)
                .await
        } else {
            None
        };

        // A refusal the signer paid for is in a block as an execution is, so Drive proved its
        // keys around that block too when the wait registered it in time. A version 1 answer
        // has a place for the pair beside the error. It is looked up after the receipt and
        // only beside one: a pair says nothing of the transition without it, and the receipt
        // keeps the time a refusal's receipt always had. The lookup may take at most half of
        // what is left of the wait, as a success's may.
        if code != 0
            && options.version == WaitResponseVersion::V1
            && options.prove_state_before_block
            && receipt.is_some()
            && let Some(budget) = execution_proof_call_budget(Some(deadline), 2)
            && let Some((before, after)) = self
                .fetch_state_transition_execution_proof(requested_hash, height, budget)
                .await
        {
            attach_refusal_state_around_block(response.get_mut(), before, after);
        }

        attach_wait_receipt(response.get_mut(), receipt);
        Ok(response)
    }

    /// Give optional block work at most half the remaining time. A missing
    /// block or a slow RPC must not cost the caller a proof or refusal.
    async fn wait_receipt(
        &self,
        height: u64,
        requested_hash: &[u8],
        code: u32,
        deadline: Instant,
    ) -> Option<TransactionReceipt> {
        let budget = execution_proof_call_budget(Some(deadline), 2)?;
        let client = Arc::clone(&self.tenderdash_client);
        let hash = requested_hash.to_vec();
        let receipt_deadline = Instant::now() + budget;
        let work = async {
            // Keep counting the block read if the caller stops waiting while
            // Tenderdash is still serving it.
            let permit = self
                .wait_receipt_permits
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| DapiError::Unavailable("block reads closed".into()))?;
            run_holding_permit(permit, async move {
                // Let a cold lookup initialize the shared cache even if the wait
                // expires, but only start the block read while it can still help.
                let quorum_type = client.validator_quorum_type().await?;
                if Instant::now() >= receipt_deadline {
                    return Err(DapiError::Timeout("receipt deadline passed".into()));
                }
                let entry = client
                    .block_batch(height..=height, true)
                    .await?
                    .pop()
                    .ok_or_else(|| DapiError::NotFound(format!("no block at height {height}")))?;
                if Instant::now() >= receipt_deadline {
                    return Err(DapiError::Timeout("receipt deadline passed".into()));
                }
                tokio::task::spawn_blocking(move || {
                    build_wait_receipt(entry, height, quorum_type, &hash, code)
                })
                .await?
            })
            .await
        };
        match timeout_at(receipt_deadline, work).await {
            Ok(Ok(receipt)) => Some(receipt),
            Ok(Err(error)) => {
                debug!(height, ?error, "Transaction receipt unavailable");
                None
            }
            Err(_) => {
                debug!(height, "Transaction receipt exceeded the wait budget");
                None
            }
        }
    }

    /// With `prove`, return the state proof. For a merged batch this shows
    /// affected state, and the separate receipt establishes execution.
    /// Otherwise an optional unverified balance comes from Drive at or after
    /// `executed_at_height`. A lagging read returns only its metadata.
    ///
    /// With `prove_state_before_block`, the proof is of the block that executed
    /// the transition and `state_before_block` of the block before it, when Drive
    /// made the pair. That is so for every kind, a merged batch on a V1 wait
    /// included. The caller keeps the state before the block only beside the
    /// receipt of the transition in that block ([`attach_wait_receipt`]).
    ///
    /// When `prove` is set, this never returns an empty result:
    /// - On V1, missing or undecodable transaction bytes and prover refusals or
    ///   failures each produce a distinct non-empty V1 error response.
    /// - On V0, a multi-item batch returns an in-band `FailedPrecondition` error
    ///   directing the client to V1, while node-local infrastructure failures
    ///   (missing/undecodable transaction bytes, prover outages or errors)
    ///   propagate as gRPC transport statuses so existing V0 SDKs retry another
    ///   node instead of treating them as terminal consensus refusals.
    async fn build_success_response(
        &self,
        tx_bytes: TransactionBytes,
        options: WaitOptions<'_>,
        executed_at_height: u64,
        deadline: Option<Instant>,
    ) -> Result<Response<WaitForStateTransitionResultResponse>, DapiError> {
        if options.prove {
            let tx_bytes = match tx_bytes {
                TransactionBytes::Present(bytes) if !bytes.is_empty() => bytes,
                TransactionBytes::Present(_) | TransactionBytes::Missing => {
                    debug!(
                        "Transaction executed, but Tenderdash returned no transaction bytes to build a proof"
                    );
                    return missing_tx_bytes_outcome(options.version);
                }
                TransactionBytes::InvalidBase64(error) => {
                    return undecodable_tx_bytes_outcome(&error, options.version);
                }
            };

            let is_multi_item = match classify_multi_item_batch(&tx_bytes, options.platform_version)
            {
                Ok(is_multi_item) => is_multi_item,
                Err(error) => {
                    debug!(
                        ?error,
                        "Transaction executed, but its bytes could not be decoded as a state transition"
                    );
                    return undecodable_tx_bytes_outcome(&error, options.version);
                }
            };
            if is_multi_item && options.version == WaitResponseVersion::V0 {
                debug!("Refusing V0 proved wait for multi-item batch; client must use V1");
                return Ok(v0_multi_item_upgrade_response());
            }

            // The proofs Drive made around the transition's block, when the client asked for
            // them and the transition was registered with Drive in time. A batch of several
            // items has its pair too, on a V1 wait: a V0 wait for one was refused above.
            // The lookup may take at most half of what is left of the wait, so the proof of
            // current state below still has time when Drive does not answer it.
            if options.prove_state_before_block
                && let Some(budget) = execution_proof_call_budget(deadline, 2)
                && let Some((before, after)) = self
                    .fetch_state_transition_execution_proof(
                        &hash_single(&tx_bytes),
                        executed_at_height,
                        budget,
                    )
                    .await
            {
                let state_before_block = Some(StateBeforeBlock {
                    proof: Some(before.0),
                    metadata: Some(before.1),
                });
                return Ok(proof_wait_response(
                    options.version,
                    after.0,
                    after.1,
                    state_before_block,
                ));
            }

            return match self.fetch_proof_for_state_transition(tx_bytes).await {
                Ok((proof, metadata)) => {
                    Ok(proof_wait_response(options.version, proof, metadata, None))
                }
                Err(error) => {
                    debug!(?error, "Failed to fetch execution proof from Drive");
                    prover_failure_outcome(error, options.version)
                }
            };
        }

        if options.request_user_balance
            && let TransactionBytes::Present(tx_bytes) = tx_bytes
            && let Some(owner_id) = transition_owner_id(&tx_bytes, options.platform_version)
            && let Some((owner_balance, metadata)) =
                self.fetch_identity_balance_unproved(owner_id).await
        {
            if metadata.height < executed_at_height {
                // The read predates the executing block: answer with that
                // state's metadata and no balance, so the caller can tell a
                // lagging node (metadata height below its transaction's
                // block) from a node that was not asked.
                tracing::warn!(
                    balance_height = metadata.height,
                    executed_at_height,
                    "Drive's state predates the block that executed the transition; not reporting the owner's balance"
                );
                return Ok(metadata_only_wait_response(options.version, metadata));
            }
            return Ok(owner_balance_wait_response(
                options.version,
                owner_balance,
                metadata,
            ));
        }

        Ok(empty_unproved_wait_response(options.version))
    }

    /// An identity's credit balance as Drive holds it now, without a proof,
    /// with the metadata of the state it was read from. `None` when Drive
    /// cannot answer, which is logged and not an error of the wait.
    async fn fetch_identity_balance_unproved(
        &self,
        identity_id: Identifier,
    ) -> Option<(u64, ResponseMetadata)> {
        let request = GetIdentityBalanceRequest {
            version: Some(get_identity_balance_request::Version::V0(
                GetIdentityBalanceRequestV0 {
                    id: identity_id.to_vec(),
                    prove: false,
                },
            )),
        };
        let mut client = self.drive_client.get_client();
        let response = match client.get_identity_balance(request).await {
            Ok(response) => response.into_inner(),
            Err(e) => {
                debug!(
                    "Failed to fetch the transition owner's balance from Drive: {}",
                    e
                );
                return None;
            }
        };
        let Some(get_identity_balance_response::Version::V0(v0)) = response.version else {
            debug!("Drive returned an identity balance response without a version");
            return None;
        };
        match (v0.result, v0.metadata) {
            (
                Some(get_identity_balance_response::get_identity_balance_response_v0::Result::Balance(
                    balance,
                )),
                Some(metadata),
            ) => Some((balance, metadata)),
            _ => {
                debug!("Drive returned no balance for the transition owner");
                None
            }
        }
    }

    /// Asks Drive to prove the state before and after the block that executes the state
    /// transition with this hash, until the returned registration is dropped.
    ///
    /// The registration's lease is picked and armed before the call, so a wait cancelled while
    /// the call is on its way still releases it. The call may take a quarter of the time left
    /// before `deadline`, and at most [`EXECUTION_PROOF_CALL_TIMEOUT`]; with too little time
    /// left there is no registration. Each registration holds one of the process's
    /// registration permits until its release with Drive ends, after the wait itself; with none
    /// free there is no registration, nor when Drive refuses it outright, which frees the
    /// permit at once. Best effort: when Drive refuses or does not answer in time, the wait
    /// answers with a proof of the state Drive holds when the transition is found.
    async fn register_state_transition_execution_proof(
        &self,
        state_transition_hash: &[u8],
        deadline: Instant,
    ) -> Option<ExecutionProofRegistration> {
        let budget = execution_proof_call_budget(Some(deadline), 4)?;
        let Ok(permit) = Arc::clone(&self.execution_proof_registration_permits).try_acquire_owned()
        else {
            debug!("too many execution proof registrations are held; this wait registers none");
            return None;
        };
        let mut registration = ExecutionProofRegistration {
            client: self.drive_client.get_internal_client(),
            state_transition_hash: state_transition_hash.to_vec(),
            lease: new_registration_lease(),
            armed: true,
            permit: Some(permit),
        };
        let request = RegisterStateTransitionExecutionProofRequest {
            state_transition_hash: state_transition_hash.to_vec(),
            lease: registration.lease.to_vec(),
        };
        let mut client = registration.client.clone();

        match timeout(
            budget,
            client.register_state_transition_execution_proof(request),
        )
        .await
        {
            Ok(Ok(_)) => {}
            Ok(Err(status)) => {
                debug!(
                    %status,
                    "Drive did not register the state transition for an execution proof"
                );
                // Drive answered that it did not take it: it is full, the request is malformed,
                // the lease counts as released, or this Drive is older and has no such call.
                // There is nothing to release, and releasing anyway would only make Drive
                // remember the lease, so the registration ends here and its permit is free for
                // another wait at once. Any other status can be of a registration Drive took
                // and whose answer was lost, so that one is kept to be released.
                if matches!(
                    status.code(),
                    Code::ResourceExhausted
                        | Code::InvalidArgument
                        | Code::FailedPrecondition
                        | Code::Unimplemented
                ) {
                    registration.armed = false;
                    return None;
                }
            }
            Err(_) => {
                debug!("Drive did not answer the execution proof registration in time");
            }
        }

        Some(registration)
    }

    /// The proofs Drive made of the state before and after the block that holds the state
    /// transition with this hash, each with its block's metadata, when Drive has them and
    /// they are the pair around the block at `executed_at_height`. Drive proves a registered
    /// transition of a block whatever its result, so the block is the one that executed the
    /// transition or the one that refused it after its signer paid.
    async fn fetch_state_transition_execution_proof(
        &self,
        state_transition_hash: &[u8],
        executed_at_height: u64,
        budget: Duration,
    ) -> Option<((Proof, ResponseMetadata), (Proof, ResponseMetadata))> {
        let request = GetStateTransitionExecutionProofRequest {
            state_transition_hash: state_transition_hash.to_vec(),
        };

        let mut client = self.drive_client.get_internal_client();
        let response =
            match timeout(budget, client.get_state_transition_execution_proof(request)).await {
                Ok(Ok(response)) => response.into_inner(),
                Ok(Err(status)) => {
                    debug!(%status, "Failed to fetch the execution proof from Drive");
                    return None;
                }
                Err(_) => {
                    debug!("Drive did not answer the execution proof lookup in time");
                    return None;
                }
            };

        execution_proof_around_block(response, executed_at_height)
    }

    /// Fetch Drive proofs for the provided state transition bytes, returning proof and metadata.
    async fn fetch_proof_for_state_transition(
        &self,
        tx_bytes: Vec<u8>,
    ) -> Result<(Proof, ResponseMetadata), ProofFetchError> {
        // Create a GetProofsRequest with the state transition
        let request = dapi_grpc::drive::v0::GetProofsRequest {
            state_transition: tx_bytes,
        };

        // Get the internal client and make the request
        let mut internal_client = self.drive_client.get_internal_client();

        match internal_client.get_proofs(request).await {
            Ok(response) => {
                let inner = response.into_inner();

                let proof = inner.proof.ok_or(ProofFetchError::EmptyResponse)?;
                let metadata = inner.metadata.ok_or(ProofFetchError::EmptyResponse)?;

                Ok((proof, metadata))
            }
            Err(status) => {
                debug!("Failed to fetch proof from Drive: {}", status);
                Err(ProofFetchError::DriveStatus(status))
            }
        }
    }
}

/// Failure modes when asking Drive's prover for a state transition's execution proof.
#[derive(Debug)]
enum ProofFetchError {
    /// Drive returned a non-OK gRPC status refusing or failing to prove the transition.
    DriveStatus(Status),
    /// Drive answered OK but omitted either `proof` or `metadata`.
    EmptyResponse,
}

/// Wire version of a `waitForStateTransitionResult` response, matching the request version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WaitResponseVersion {
    V0,
    V1,
}

/// Determine the response version corresponding to a wait request.
pub(super) fn wait_response_version(
    request: &WaitForStateTransitionResultRequest,
) -> WaitResponseVersion {
    match request.version {
        Some(wait_for_state_transition_result_request::Version::V1(_)) => WaitResponseVersion::V1,
        Some(wait_for_state_transition_result_request::Version::V0(_)) | None => {
            WaitResponseVersion::V0
        }
    }
}

/// What a wait asked for.
#[derive(Clone, Copy, Debug)]
struct WaitOptions<'a> {
    /// Response wire version matching the request.
    version: WaitResponseVersion,
    /// A proof of the transition's keys.
    prove: bool,
    /// Without a proof, the owner's balance.
    request_user_balance: bool,
    /// With a proof, the state before the transition's block too.
    prove_state_before_block: bool,
    /// Supported codec for already executed split transactions.
    platform_version: &'a PlatformVersion,
}

fn error_to_wait_response(
    error: TenderdashStatus,
    version: WaitResponseVersion,
) -> Response<WaitForStateTransitionResultResponse> {
    match version {
        WaitResponseVersion::V0 => error.into_wait_response_v0(),
        WaitResponseVersion::V1 => error.into_wait_response_v1(),
    }
}

fn missing_tx_bytes_outcome(
    version: WaitResponseVersion,
) -> Result<Response<WaitForStateTransitionResultResponse>, DapiError> {
    let message = "transaction executed, but Tenderdash did not return its bytes to build a proof"
        .to_string();
    match version {
        WaitResponseVersion::V0 => Err(DapiError::Status(Status::data_loss(message))),
        WaitResponseVersion::V1 => Ok(error_to_wait_response(
            TenderdashStatus::new(Code::DataLoss as i64, Some(message), None),
            WaitResponseVersion::V1,
        )),
    }
}

fn undecodable_tx_bytes_outcome(
    error: &dyn Display,
    version: WaitResponseVersion,
) -> Result<Response<WaitForStateTransitionResultResponse>, DapiError> {
    let message = format!(
        "transaction executed, but its bytes could not be decoded to build a proof: {error}"
    );
    match version {
        WaitResponseVersion::V0 => Err(DapiError::Status(Status::data_loss(message))),
        WaitResponseVersion::V1 => Ok(error_to_wait_response(
            TenderdashStatus::new(Code::DataLoss as i64, Some(message), None),
            WaitResponseVersion::V1,
        )),
    }
}

fn v0_multi_item_upgrade_response() -> Response<WaitForStateTransitionResultResponse> {
    error_to_wait_response(
        TenderdashStatus::new(
            Code::FailedPrecondition as i64,
            Some(
                "multi-item batch state transitions require waitForStateTransitionResult v1"
                    .to_string(),
            ),
            None,
        ),
        WaitResponseVersion::V0,
    )
}

fn prover_failure_outcome(
    error: ProofFetchError,
    version: WaitResponseVersion,
) -> Result<Response<WaitForStateTransitionResultResponse>, DapiError> {
    let (code, message) = match error {
        ProofFetchError::DriveStatus(status) => {
            let code = if status.code() == Code::Ok {
                Code::Internal
            } else {
                status.code()
            };
            let detail = if status.message().is_empty() {
                status.to_string()
            } else {
                status.message().to_string()
            };
            (code, format!("failed to build execution proof: {detail}"))
        }
        ProofFetchError::EmptyResponse => (
            Code::Internal,
            "Drive returned no proof for executed state transition".to_string(),
        ),
    };
    match version {
        WaitResponseVersion::V0 => {
            // Legacy JS clients treat transport `DeadlineExceeded` as a non-retryable
            // client timeout (`throwDeadlineExceeded`), so map a backend prover timeout
            // to `Unavailable` on V0 while preserving the descriptive detail message.
            let v0_code = if code == Code::DeadlineExceeded {
                Code::Unavailable
            } else {
                code
            };
            Err(DapiError::Status(Status::new(v0_code, message)))
        }
        WaitResponseVersion::V1 => Ok(error_to_wait_response(
            TenderdashStatus::new(code as i64, Some(message), None),
            WaitResponseVersion::V1,
        )),
    }
}

fn proof_wait_response(
    version: WaitResponseVersion,
    proof: Proof,
    metadata: ResponseMetadata,
    state_before_block: Option<StateBeforeBlock>,
) -> Response<WaitForStateTransitionResultResponse> {
    let body = match version {
        WaitResponseVersion::V0 => WaitForStateTransitionResultResponse {
            version: Some(wait_for_state_transition_result_response::Version::V0(
                wait_for_state_transition_result_response::WaitForStateTransitionResultResponseV0 {
                    result: Some(wait_for_state_transition_result_response_v0::Result::Proof(
                        proof,
                    )),
                    metadata: Some(metadata),
                    state_before_block,
                    transaction_receipt: None,
                },
            )),
        },
        WaitResponseVersion::V1 => WaitForStateTransitionResultResponse {
            version: Some(wait_for_state_transition_result_response::Version::V1(
                wait_for_state_transition_result_response::WaitForStateTransitionResultResponseV1 {
                    transaction_receipt: None,
                    result: Some(wait_for_state_transition_result_response_v1::Result::Proof(
                        proof,
                    )),
                    metadata: Some(metadata),
                    state_before_block,
                    state_after_block: None,
                },
            )),
        },
    };
    body.into()
}

fn owner_balance_wait_response(
    version: WaitResponseVersion,
    owner_balance: u64,
    metadata: ResponseMetadata,
) -> Response<WaitForStateTransitionResultResponse> {
    let body = match version {
        WaitResponseVersion::V0 => WaitForStateTransitionResultResponse {
            version: Some(wait_for_state_transition_result_response::Version::V0(
                wait_for_state_transition_result_response::WaitForStateTransitionResultResponseV0 {
                    result: Some(
                        wait_for_state_transition_result_response_v0::Result::SuccessWithOwnerBalance(
                            SuccessWithOwnerBalance { owner_balance },
                        ),
                    ),
                    metadata: Some(metadata),
                    state_before_block: None,
                    transaction_receipt: None,
                },
            )),
        },
        WaitResponseVersion::V1 => WaitForStateTransitionResultResponse {
            version: Some(wait_for_state_transition_result_response::Version::V1(
                wait_for_state_transition_result_response::WaitForStateTransitionResultResponseV1 {
                    transaction_receipt: None,
                    result: Some(
                        wait_for_state_transition_result_response_v1::Result::SuccessWithOwnerBalance(
                            SuccessWithOwnerBalance { owner_balance },
                        ),
                    ),
                    metadata: Some(metadata),
                    state_before_block: None,
                    state_after_block: None,
                },
            )),
        },
    };
    body.into()
}

fn metadata_only_wait_response(
    version: WaitResponseVersion,
    metadata: ResponseMetadata,
) -> Response<WaitForStateTransitionResultResponse> {
    let body = match version {
        WaitResponseVersion::V0 => WaitForStateTransitionResultResponse {
            version: Some(wait_for_state_transition_result_response::Version::V0(
                wait_for_state_transition_result_response::WaitForStateTransitionResultResponseV0 {
                    result: None,
                    metadata: Some(metadata),
                    state_before_block: None,
                    transaction_receipt: None,
                },
            )),
        },
        WaitResponseVersion::V1 => WaitForStateTransitionResultResponse {
            version: Some(wait_for_state_transition_result_response::Version::V1(
                wait_for_state_transition_result_response::WaitForStateTransitionResultResponseV1 {
                    transaction_receipt: None,
                    result: None,
                    metadata: Some(metadata),
                    state_before_block: None,
                    state_after_block: None,
                },
            )),
        },
    };
    body.into()
}

fn empty_unproved_wait_response(
    version: WaitResponseVersion,
) -> Response<WaitForStateTransitionResultResponse> {
    let body = match version {
        WaitResponseVersion::V0 => WaitForStateTransitionResultResponse {
            version: Some(wait_for_state_transition_result_response::Version::V0(
                wait_for_state_transition_result_response::WaitForStateTransitionResultResponseV0 {
                    result: None,
                    metadata: None,
                    state_before_block: None,
                    transaction_receipt: None,
                },
            )),
        },
        WaitResponseVersion::V1 => WaitForStateTransitionResultResponse {
            version: Some(wait_for_state_transition_result_response::Version::V1(
                wait_for_state_transition_result_response::WaitForStateTransitionResultResponseV1 {
                    transaction_receipt: None,
                    result: None,
                    metadata: None,
                    state_before_block: None,
                    state_after_block: None,
                },
            )),
        },
    };
    body.into()
}

/// Whether the answer of a wait is one a receipt goes with: every version 1 answer, and a
/// version 0 answer when the wait asked for a proof and for the state before the block,
/// where the receipt is what shows the transition is in the block the two proofs are around.
/// A version 0 wait that did not ask gets none, and costs no block read.
fn answer_takes_receipt(
    response: &WaitForStateTransitionResultResponse,
    options: WaitOptions<'_>,
    code: u32,
) -> bool {
    let reports_error = match &response.version {
        Some(wait_for_state_transition_result_response::Version::V1(wait)) => {
            matches!(wait.result, Some(V1Result::Error(_)))
        }
        Some(wait_for_state_transition_result_response::Version::V0(wait))
            if options.prove_state_before_block =>
        {
            matches!(wait.result, Some(V0Result::Error(_)))
        }
        Some(wait_for_state_transition_result_response::Version::V0(_)) | None => return false,
    };
    // A local failure to obtain a state proof is not a paid refusal.
    code != 0 || !reports_error
}

/// Put the pair Drive made around the block of a paid refusal beside the error of a version 1
/// answer: the state before the block, and the state after it in the field a refusal has for
/// what a success carries as its own proof. Any other answer is left as it is.
///
/// Whether the pair stays is decided by [`attach_wait_receipt`], which the caller runs next:
/// only beside the receipt of the block the two proofs are around.
fn attach_refusal_state_around_block(
    response: &mut WaitForStateTransitionResultResponse,
    before: (Proof, ResponseMetadata),
    after: (Proof, ResponseMetadata),
) {
    let Some(wait_for_state_transition_result_response::Version::V1(wait)) = &mut response.version
    else {
        return;
    };
    if !matches!(wait.result, Some(V1Result::Error(_))) {
        return;
    }
    wait.state_before_block = Some(StateBeforeBlock {
        proof: Some(before.0),
        metadata: Some(before.1),
    });
    wait.state_after_block = Some(StateAfterBlock {
        proof: Some(after.0),
        metadata: Some(after.1),
    });
}

/// Put `receipt` in the answer when it is of the block the answer's proof is of or of an
/// earlier one, and keep the answer's state before the block only when the receipt is of the
/// block the two state proofs are around.
///
/// A proof of the receipt's own height is the state of the receipt's own block, and names it
/// ([`check_block_of_state_proof`]): a receipt of another block of that height says the
/// transition is somewhere the proof is not about, so it is left out, and with it the state
/// before the block. A proof of a later block names a later block, which says nothing about
/// the receipt's.
///
/// The two state proofs say what one block changed. That it is the block which holds the
/// transition is shown by the receipt alone, so a pair this node cannot put a receipt beside
/// is not handed out: there was no time or no block data to build one, or its block is not
/// the one the two proofs name, which a client would refuse
/// ([`check_block_of_state_proofs`]). The answer then keeps its proof, which is of the block
/// that executed the transition.
///
/// A paid refusal of a version 1 wait carries the pair as its state before and after the
/// block ([`attach_refusal_state_around_block`]), and it is held to the same rule: both sides
/// stay beside a receipt of the block they are around, and both go otherwise, never one
/// without the other. The receipt of a refusal stays either way: it proves the refusal on its
/// own, as it did before a refusal had a pair.
fn attach_wait_receipt(
    response: &mut WaitForStateTransitionResultResponse,
    receipt: Option<TransactionReceipt>,
) {
    let (proof, metadata, state_before_block, state_after_block, slot) = match &mut response.version
    {
        Some(wait_for_state_transition_result_response::Version::V0(wait)) => (
            match &wait.result {
                Some(V0Result::Proof(proof)) => Some(proof),
                _ => None,
            },
            wait.metadata.as_ref(),
            &mut wait.state_before_block,
            None,
            &mut wait.transaction_receipt,
        ),
        Some(wait_for_state_transition_result_response::Version::V1(wait)) => (
            match &wait.result {
                Some(V1Result::Proof(proof)) => Some(proof),
                _ => None,
            },
            wait.metadata.as_ref(),
            &mut wait.state_before_block,
            Some(&mut wait.state_after_block),
            &mut wait.transaction_receipt,
        ),
        None => return,
    };

    let receipt = receipt.filter(|receipt| {
        let (Some(block), Some(proof), Some(metadata)) =
            (receipt.block_proof.as_ref(), proof, metadata)
        else {
            // No proof to hold the receipt to: a refusal, or success without a proof
            return true;
        };
        let Ok((header, _)) = proof_parts(block) else {
            return false;
        };
        let consistent = if metadata.height == header.height {
            check_block_of_state_proof(block, proof).is_ok()
        } else {
            metadata.height > header.height
        };
        if !consistent {
            tracing::warn!(
                proof_height = metadata.height,
                receipt_height = header.height,
                "Drive's proof is not of the block Tenderdash holds the transition in, nor of a later one; not sending the receipt"
            );
        }
        consistent
    });

    // The side of the transition's own block: the answer's proof on a success, the state after
    // the block on a paid refusal, which has no proof of its own
    let state_after = state_after_block.as_deref().and_then(Option::as_ref);
    let of_block = proof.or(state_after.and_then(|after| after.proof.as_ref()));
    if state_before_block.is_some() || state_after.is_some() {
        let around_receipt = match (
            receipt.as_ref().and_then(|receipt| receipt.block_proof.as_ref()),
            of_block,
            state_before_block
                .as_ref()
                .and_then(|before| before.proof.as_ref()),
        ) {
            (Some(block), Some(of_block), Some(before)) => {
                check_block_of_state_proofs(block, of_block, before)
                    .inspect_err(|error| {
                        tracing::warn!(
                            %error,
                            "Drive's execution proof is not around the block Tenderdash holds the transition in; not using the state before the block"
                        );
                    })
                    .is_ok()
            }
            _ => {
                debug!(
                    "No receipt for the transition, or one side of the pair around its block is missing; not using either side"
                );
                false
            }
        };
        if !around_receipt {
            *state_before_block = None;
            if let Some(state_after_block) = state_after_block {
                *state_after_block = None;
            }
        }
    }
    *slot = receipt;
}

/// Convert a transaction lookup into the same input as a subscription event.
fn indexed_event(tx: TxResponse) -> TransactionEvent {
    let result = tx.tx_result;
    let result = if result.code == 0 {
        TransactionResult::Success
    } else {
        TransactionResult::Error {
            code: result.code,
            info: result.info,
            data: (!result.data.is_empty()).then_some(result.data),
        }
    };
    TransactionEvent {
        hash: tx.hash,
        height: u64::try_from(tx.height).unwrap_or(0),
        result,
        tx: TransactionBytes::decode(Some(&tx.tx)),
    }
}

/// Locate the requested transaction in the committed block, independently of
/// the indexer's position. Split transactions already contain the witness hash.
fn build_wait_receipt(
    entry: BlockBatchEntry,
    height: u64,
    quorum_type: u32,
    requested_hash: &[u8],
    code: u32,
) -> DAPIResult<TransactionReceipt> {
    let result = entry.block?;
    let block = result
        .block
        .ok_or_else(|| DapiError::NotFound(format!("no block at height {height}")))?;
    let txs = block.data.txs;
    let results = held_block_results(height, entry.results)?;
    if txs.len() != results.len() {
        return Err(DapiError::Internal(format!(
            "transaction/result count mismatch at height {height}"
        )));
    }
    let hashes = transaction_hashes(&txs)?;
    // Identical bytes can occur more than once with different results.
    let index = hashes
        .iter()
        .zip(&results)
        .position(|(hash, result)| hash == requested_hash && result.code == code)
        .ok_or_else(|| {
            DapiError::NotFound(format!(
                "no matching transaction and result at height {height}"
            ))
        })?;
    let execution = &results[index];
    let commit = entry
        .commit
        .ok_or_else(|| DapiError::NotFound(format!("no commit at height {height}")))??;
    let proof = build_block_proof(height, &result.block_id, commit, quorum_type)?;
    let paths = transaction_proofs_with_hashes(&proof, &hashes, &results, &[index])?
        .pop()
        .ok_or_else(|| DapiError::Internal("missing transaction paths".into()))?;
    Ok(TransactionReceipt {
        code: execution.code,
        result_data: base64_decode(&execution.data)
            .ok_or_else(|| DapiError::Internal("invalid result data".into()))?,
        gas_used: execution.gas_used,
        block_proof: Some(proof),
        transaction_proof: Some(paths),
    })
}

/// Classify whether `state_transition_bytes` decodes to a transition that Drive's
/// merged multi-item batch proof path owns, failing when the bytes cannot be
/// deserialized as a state transition.
fn classify_multi_item_batch(
    state_transition_bytes: &[u8],
    platform_version: &PlatformVersion,
) -> Result<bool, Box<dpp::ProtocolError>> {
    let transition =
        StateTransition::deserialize_committed_for_proof(state_transition_bytes, platform_version)
            .map_err(Box::new)?;
    Ok(state_transition_may_have_merged_proof(&transition))
}

/// Time limit for each optional registration, proof pair or receipt lookup.
/// After that the wait continues without it for the remainder of its deadline.
const EXECUTION_PROOF_CALL_TIMEOUT: Duration = Duration::from_secs(1);

/// When a wait's optional calls must be done: by the wait's own deadline, or by the
/// ingress layer's [`IngressDeadline`] when that comes first.
fn optional_work_deadline(wait_deadline: Instant, ingress_deadline: Option<Instant>) -> Instant {
    ingress_deadline.map_or(wait_deadline, |ingress| ingress.min(wait_deadline))
}

/// The least time worth giving an optional call; with less left it is not made.
const MIN_EXECUTION_PROOF_CALL_BUDGET: Duration = Duration::from_millis(10);

/// How long an optional call for an execution proof or receipt may take: `1 / share` of the time
/// left before `deadline`, so the rest of the wait keeps the remainder, and at most
/// [`EXECUTION_PROOF_CALL_TIMEOUT`]. `None` when too little time is left to make it.
fn execution_proof_call_budget(deadline: Option<Instant>, share: u32) -> Option<Duration> {
    let budget = match deadline {
        Some(deadline) => (deadline.saturating_duration_since(Instant::now()) / share)
            .min(EXECUTION_PROOF_CALL_TIMEOUT),
        None => EXECUTION_PROOF_CALL_TIMEOUT,
    };
    (budget >= MIN_EXECUTION_PROOF_CALL_BUDGET).then_some(budget)
}

/// A lease no other registration has: an issuer half drawn at random once per process, and a
/// sequence number that increases for every lease, as Drive's low-water marks expect.
fn new_registration_lease() -> [u8; 16] {
    static PROCESS: OnceLock<u64> = OnceLock::new();
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let process = *PROCESS.get_or_init(|| RandomState::new().build_hasher().finish());
    let mut lease = [0; 16];
    lease[..8].copy_from_slice(&process.to_be_bytes());
    lease[8..].copy_from_slice(&NEXT.fetch_add(1, Ordering::Relaxed).to_be_bytes());
    lease
}

/// A state transition this wait registered with Drive for an execution proof, under a lease of
/// its own. Dropping it releases the lease, so a registration never outlives the wait that made
/// it: a client that waits for transitions that never land frees Drive's slots as its waits
/// end. Releasing only that lease never touches another wait's registration of the same
/// transition.
struct ExecutionProofRegistration {
    client: DriveInternalClient<DriveChannel>,
    state_transition_hash: Vec<u8>,
    lease: [u8; 16],
    /// Whether Drive may hold the registration, so it has to be released.
    armed: bool,
    /// The process's registration permit, held until the release with Drive ends.
    permit: Option<OwnedSemaphorePermit>,
}

impl Drop for ExecutionProofRegistration {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        // Drop cannot wait, so the call runs on its own. Outside a runtime there is nothing to
        // run it on; Drive then forgets the registration once it has outlived its lifetime.
        let Ok(runtime) = Handle::try_current() else {
            return;
        };
        let mut client = self.client.clone();
        let request = UnregisterStateTransitionExecutionProofRequest {
            state_transition_hash: mem::take(&mut self.state_transition_hash),
            lease: self.lease.to_vec(),
        };
        let permit = self.permit.take();
        runtime.spawn(async move {
            // Releases still on their way count against the registrations held
            let _permit = permit;
            match timeout(
                EXECUTION_PROOF_CALL_TIMEOUT,
                client.unregister_state_transition_execution_proof(request),
            )
            .await
            {
                Ok(Ok(_)) => {}
                Ok(Err(status)) => debug!(
                    %status,
                    "Drive did not release the execution proof registration"
                ),
                Err(_) => debug!("Drive did not answer the execution proof release in time"),
            }
        });
    }
}

/// The two sides of an execution proof, each with its block's metadata, when both are whole and
/// they are the pair around the block at `executed_at_height`: the state the block before it
/// left, and the state it left. Anything else is no pair, and the caller falls back to a proof
/// of the state Drive holds now.
fn execution_proof_around_block(
    response: GetStateTransitionExecutionProofResponse,
    executed_at_height: u64,
) -> Option<((Proof, ResponseMetadata), (Proof, ResponseMetadata))> {
    let before = response.before?;
    let after = response.after?;
    let before = (before.proof?, before.metadata?);
    let after = (after.proof?, after.metadata?);

    if after.1.height != executed_at_height
        || before.1.height.checked_add(1) != Some(after.1.height)
    {
        tracing::warn!(
            before_height = before.1.height,
            after_height = after.1.height,
            executed_at_height,
            "Drive's execution proof is not of the block that executed the transition; not using it"
        );
        return None;
    }

    Some((before, after))
}

/// The identity that owns a state transition: the one whose credit balance a
/// wait that asks for the user's balance reports back. `None` for a transition
/// without an owner and for bytes that do not decode.
fn transition_owner_id(
    state_transition_bytes: &[u8],
    platform_version: &PlatformVersion,
) -> Option<Identifier> {
    StateTransition::deserialize_committed_for_proof(state_transition_bytes, platform_version)
        .ok()?
        .owner_id()
}

pub(super) fn validate_state_transition_hash(hash: &[u8]) -> Result<(), DapiError> {
    if hash.len() != STATE_TRANSITION_HASH_SIZE {
        return Err(DapiError::InvalidArgument(format!(
            "state transition hash must be {STATE_TRANSITION_HASH_SIZE} bytes, got {}",
            hash.len()
        )));
    }

    Ok(())
}

/// Convert a `DapiError` into the gRPC error response expected by waitForStateTransitionResult callers.
pub(super) fn build_wait_for_state_transition_error_response(
    error: &DapiError,
    version: WaitResponseVersion,
) -> Response<WaitForStateTransitionResultResponse> {
    // TenderdashStatus has everything we need
    let tenderdash_status = if let DapiError::TenderdashClientError(e) = error {
        e.clone()
    } else {
        let status = error.to_status();
        let message = if status.message().is_empty() {
            None
        } else {
            Some(status.message().to_string())
        };
        TenderdashStatus::new(status.code() as i64, message, None)
    };

    tracing::debug!(
        error = %error,
        ?tenderdash_status,
        code = tenderdash_status.code,
        ?version,
        "Mapping DapiError to WaitForStateTransitionResultResponse"
    );
    error_to_wait_response(tenderdash_status, version)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dapi_grpc::platform::v0::StateTransitionBroadcastError;
    use dpp::serialization::PlatformSerializable;
    use dpp::state_transition::batch_transition::BatchTransition;
    use dpp::state_transition::batch_transition::BatchTransitionV0;
    use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransition;
    use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
    use dpp::state_transition::batch_transition::document_base_transition::v0::DocumentBaseTransitionV0;
    use dpp::state_transition::batch_transition::document_delete_transition::DocumentDeleteTransition;
    use dpp::state_transition::batch_transition::document_delete_transition::DocumentDeleteTransitionV0;
    use dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
    use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;

    mod drive_calls {
        use super::super::{
            EXECUTION_PROOF_CALL_TIMEOUT, ExecutionProofRegistration, StateAfterBlock,
            StateBeforeBlock, SuccessWithOwnerBalance, WaitOptions, WaitResponseVersion,
            classify_multi_item_batch,
        };
        use super::event_wait::{Lookup, LookupTenderdash};
        use crate::clients::drive_client::{DriveChannel, DriveClient};
        use crate::clients::tenderdash_client::BlockTxResult;
        use crate::clients::tenderdash_websocket::TransactionBytes;
        use crate::clients::{TransactionEvent, TransactionResult};
        use crate::error::DapiError;
        use crate::server::grpc::IngressDeadline;
        use crate::services::platform_service::block_proof::{
            signed_block_proof, tenderdash_commit_json,
        };
        use crate::services::platform_service::error_mapping::ABCI_RESPONSE_INFO_ITEM_INDEX_KEY;
        use crate::services::platform_service::protobuf_request_errors::channel;
        use crate::services::platform_service::{
            MAX_CONCURRENT_WAIT_RECEIPTS, PlatformServiceImpl,
        };
        use crate::services::streaming_service::StreamingEvent;
        use base64::Engine;
        use base64::prelude::BASE64_STANDARD as STANDARD;
        use dapi_grpc::Message;
        use dapi_grpc::drive::v0::drive_internal_server::{DriveInternal, DriveInternalServer};
        use dapi_grpc::drive::v0::get_state_transition_execution_proof_response::StateAtBlock;
        use dapi_grpc::drive::v0::{
            GetProofsRequest, GetProofsResponse, GetStateTransitionExecutionProofRequest,
            GetStateTransitionExecutionProofResponse, RegisterStateTransitionExecutionProofRequest,
            RegisterStateTransitionExecutionProofResponse,
            UnregisterStateTransitionExecutionProofRequest,
            UnregisterStateTransitionExecutionProofResponse,
        };
        use dapi_grpc::platform::v0::get_identity_balance_response::{
            GetIdentityBalanceResponseV0, get_identity_balance_response_v0::Result as BalanceResult,
        };
        use dapi_grpc::platform::v0::platform_server::Platform;
        use dapi_grpc::platform::v0::wait_for_state_transition_result_request::{
            Version as WaitRequestVersion, WaitForStateTransitionResultRequestV0,
            WaitForStateTransitionResultRequestV1,
        };
        use dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
            Version as WaitResponseProtoVersion, WaitForStateTransitionResultResponseV0,
            wait_for_state_transition_result_response_v0::Result as WaitResult,
            wait_for_state_transition_result_response_v1::Result as WaitV1Result,
        };
        use dapi_grpc::platform::v0::{
            GetIdentityBalanceRequest, GetIdentityBalanceResponse, get_identity_balance_request,
            get_identity_balance_response,
        };
        use dapi_grpc::platform::v0::{
            Proof, ResponseMetadata, TenderdashBlockProof, WaitForStateTransitionResultRequest,
            WaitForStateTransitionResultResponse,
        };
        use dapi_grpc::tonic::codegen::http::{HeaderMap, HeaderValue, Response as HttpResponse};
        use dapi_grpc::tonic::transport::Server;
        use dapi_grpc::tonic::{Code, Request, Response, Status};
        use dpp::platform_value::platform_value;
        use dpp::serialization::PlatformSerializable;
        use dpp::state_transition::StateTransition;
        use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
        use dpp::state_transition::split_form::RawStateTransition;
        use dpp::util::hash::hash_single;
        use dpp::version::{FeatureVersionBounds, PlatformVersion};
        use drive_proof_verifier::block_proof::fixtures::{
            QUORUM_HASH, QUORUM_TYPE, TestQuorum, sign, state_proofs_around,
        };
        use drive_proof_verifier::{
            VerifiedTransactionReceipt, verify_wait_inclusion, verify_wait_transaction_receipt,
        };
        use serde_json::{Value, json};
        use std::future::pending;
        use std::sync::{Arc, Mutex};
        use std::time::Duration;
        use tokio::sync::{Notify, Semaphore};
        use tokio::task::JoinHandle;
        use tokio::time::Instant;
        use tokio_stream::StreamExt;
        use tower::ServiceBuilder;
        use tower_http::trace::TraceLayer;

        /// One call Drive received, with the hash or bytes and the lease it named.
        #[derive(Clone, Debug, PartialEq)]
        enum Call {
            Register(Vec<u8>, Vec<u8>),
            Unregister(Vec<u8>, Vec<u8>),
            GetExecutionProof(Vec<u8>),
            GetProofs(Vec<u8>),
        }

        /// How the Drive stand-in answers a registration.
        #[derive(Clone, Copy)]
        enum Registration {
            Take,
            /// Refuse it with this code
            Refuse(Code),
            /// Take it, and never answer
            Stall,
        }

        /// How the Drive stand-in answers `get_proofs`.
        #[derive(Clone)]
        enum ProofsAnswer {
            Ok,
            /// Return this gRPC status error (prover refusal / failure).
            Refuse(Code, String),
            /// Return Ok with missing proof/metadata.
            Empty,
        }

        /// A Drive stand-in that records the internal calls it receives and answers them as
        /// configured.
        #[derive(Clone)]
        struct RecordingDrive {
            calls: Arc<Mutex<Vec<Call>>>,
            registration: Registration,
            proofs_answer: ProofsAnswer,
            execution_proof: GetStateTransitionExecutionProofResponse,
            stall_execution_proof: bool,
            /// When set, an unregister is recorded and answered only once this is notified
            unregister_gate: Option<Arc<Notify>>,
        }

        impl RecordingDrive {
            fn record(&self, call: Call) {
                self.calls.lock().unwrap().push(call);
            }
        }

        fn state_at(height: u64) -> StateAtBlock {
            StateAtBlock {
                proof: Some(proof_of(height)),
                metadata: Some(metadata_at(height)),
            }
        }

        fn proof_of(height: u64) -> Proof {
            Proof {
                grovedb_proof: vec![height as u8],
                ..Default::default()
            }
        }

        fn metadata_at(height: u64) -> ResponseMetadata {
            ResponseMetadata {
                chain_id: "dash-1".into(),
                height,
                ..Default::default()
            }
        }

        /// What Drive answers for the current state: a proof at height 99.
        const CURRENT_HEIGHT: u64 = 99;

        #[dapi_grpc::tonic::async_trait]
        impl DriveInternal for RecordingDrive {
            async fn get_proofs(
                &self,
                request: Request<GetProofsRequest>,
            ) -> Result<Response<GetProofsResponse>, Status> {
                self.record(Call::GetProofs(request.into_inner().state_transition));
                match &self.proofs_answer {
                    ProofsAnswer::Ok => Ok(Response::new(GetProofsResponse {
                        proof: Some(proof_of(CURRENT_HEIGHT)),
                        metadata: Some(metadata_at(CURRENT_HEIGHT)),
                    })),
                    ProofsAnswer::Refuse(code, message) => Err(Status::new(*code, message.clone())),
                    ProofsAnswer::Empty => Ok(Response::new(GetProofsResponse {
                        proof: None,
                        metadata: None,
                    })),
                }
            }

            async fn register_state_transition_execution_proof(
                &self,
                request: Request<RegisterStateTransitionExecutionProofRequest>,
            ) -> Result<Response<RegisterStateTransitionExecutionProofResponse>, Status>
            {
                let request = request.into_inner();
                // Drive takes the registration before it answers
                self.record(Call::Register(request.state_transition_hash, request.lease));
                match self.registration {
                    Registration::Take => {}
                    Registration::Refuse(code) => return Err(Status::new(code, "refused")),
                    Registration::Stall => pending::<()>().await,
                }
                Ok(Response::new(
                    RegisterStateTransitionExecutionProofResponse {},
                ))
            }

            async fn unregister_state_transition_execution_proof(
                &self,
                request: Request<UnregisterStateTransitionExecutionProofRequest>,
            ) -> Result<Response<UnregisterStateTransitionExecutionProofResponse>, Status>
            {
                let request = request.into_inner();
                self.record(Call::Unregister(
                    request.state_transition_hash,
                    request.lease,
                ));
                if let Some(gate) = &self.unregister_gate {
                    gate.notified().await;
                }
                Ok(Response::new(
                    UnregisterStateTransitionExecutionProofResponse {},
                ))
            }

            async fn get_state_transition_execution_proof(
                &self,
                request: Request<GetStateTransitionExecutionProofRequest>,
            ) -> Result<Response<GetStateTransitionExecutionProofResponse>, Status> {
                self.record(Call::GetExecutionProof(
                    request.into_inner().state_transition_hash,
                ));
                if self.stall_execution_proof {
                    pending::<()>().await;
                }
                Ok(Response::new(self.execution_proof.clone()))
            }
        }

        struct Fixture {
            service: PlatformServiceImpl,
            calls: Arc<Mutex<Vec<Call>>>,
            server: JoinHandle<()>,
        }

        impl Drop for Fixture {
            fn drop(&mut self) {
                self.server.abort();
            }
        }

        impl Fixture {
            fn new(registration: Registration) -> Self {
                Self::serving(RecordingDrive {
                    calls: Default::default(),
                    registration,
                    proofs_answer: ProofsAnswer::Ok,
                    execution_proof: Default::default(),
                    stall_execution_proof: false,
                    unregister_gate: None,
                })
            }

            fn with_proofs_answer(proofs_answer: ProofsAnswer) -> Self {
                Self::serving(RecordingDrive {
                    calls: Default::default(),
                    registration: Registration::Take,
                    proofs_answer,
                    execution_proof: Default::default(),
                    stall_execution_proof: false,
                    unregister_gate: None,
                })
            }

            fn with_execution_proof(
                execution_proof: GetStateTransitionExecutionProofResponse,
            ) -> Self {
                Self::serving(RecordingDrive {
                    calls: Default::default(),
                    registration: Registration::Take,
                    proofs_answer: ProofsAnswer::Ok,
                    execution_proof,
                    stall_execution_proof: false,
                    unregister_gate: None,
                })
            }

            fn serving(drive: RecordingDrive) -> Self {
                let calls = Arc::clone(&drive.calls);
                let (client_io, server_io) = tokio::io::duplex(64 * 1024);
                let server = tokio::spawn(async move {
                    let incoming = tokio_stream::iter([Ok::<_, std::io::Error>(server_io)])
                        .chain(tokio_stream::pending());
                    Server::builder()
                        .add_service(DriveInternalServer::new(drive))
                        .serve_with_incoming(incoming)
                        .await
                        .expect("serve the Drive stand-in");
                });
                let traced: DriveChannel = ServiceBuilder::new()
                    .layer(TraceLayer::new_for_http())
                    .service(channel(client_io, "http://drive.in-memory"));
                Self {
                    service: PlatformServiceImpl::with_test_drive(DriveClient::from_test_channel(
                        traced,
                    )),
                    calls,
                    server,
                }
            }

            fn calls(&self) -> Vec<Call> {
                self.calls.lock().unwrap().clone()
            }

            /// Wait until Drive has received `count` calls.
            async fn wait_for_calls(&self, count: usize) {
                tokio::time::timeout(Duration::from_secs(10), async {
                    while self.calls().len() < count {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                })
                .await
                .expect("the calls reach Drive");
            }

            async fn fill_success_result(
                &self,
                tx: &[u8],
                prove_state_before_block: bool,
                executed_at_height: u64,
            ) -> WaitForStateTransitionResultResponseV0 {
                self.fill_success_result_before(
                    tx,
                    prove_state_before_block,
                    executed_at_height,
                    Some(far_deadline()),
                )
                .await
            }

            async fn fill_success_result_before(
                &self,
                tx: &[u8],
                prove_state_before_block: bool,
                executed_at_height: u64,
                deadline: Option<Instant>,
            ) -> WaitForStateTransitionResultResponseV0 {
                let response = self
                    .service
                    .build_success_response(
                        TransactionBytes::Present(tx.to_vec()),
                        WaitOptions {
                            platform_version: PlatformVersion::latest(),
                            version: WaitResponseVersion::V0,
                            prove: true,
                            request_user_balance: false,
                            prove_state_before_block,
                        },
                        executed_at_height,
                        deadline,
                    )
                    .await
                    .expect("expected success response");
                let Some(WaitResponseProtoVersion::V0(v0)) = response.into_inner().version else {
                    panic!("expected V0 response");
                };
                v0
            }
        }

        fn pair(before: u64, after: u64) -> GetStateTransitionExecutionProofResponse {
            GetStateTransitionExecutionProofResponse {
                before: Some(state_at(before)),
                after: Some(state_at(after)),
            }
        }

        /// A deadline far enough that every optional call gets its whole budget.
        fn far_deadline() -> Instant {
            Instant::now() + Duration::from_secs(30)
        }

        /// The lease a recorded registration was taken with.
        fn registered_lease(call: &Call) -> Vec<u8> {
            match call {
                Call::Register(_, lease) => lease.clone(),
                other => panic!("expected a registration, got {other:?}"),
            }
        }

        #[tokio::test]
        async fn should_release_the_lease_a_registration_was_taken_with_when_it_is_dropped() {
            let fixture = Fixture::new(Registration::Take);

            let registration: ExecutionProofRegistration = fixture
                .service
                .register_state_transition_execution_proof(&[7; 32], far_deadline())
                .await
                .expect("expected time to register");
            let lease = registered_lease(&fixture.calls()[0]);
            assert_eq!(lease.len(), 16);

            drop(registration);
            fixture.wait_for_calls(2).await;

            assert_eq!(
                fixture.calls(),
                vec![
                    Call::Register(vec![7; 32], lease.clone()),
                    Call::Unregister(vec![7; 32], lease),
                ]
            );
        }

        #[tokio::test]
        async fn should_take_a_lease_of_its_own_for_each_registration() {
            let fixture = Fixture::new(Registration::Take);

            let first = fixture
                .service
                .register_state_transition_execution_proof(&[7; 32], far_deadline())
                .await
                .expect("expected time to register");
            let second = fixture
                .service
                .register_state_transition_execution_proof(&[7; 32], far_deadline())
                .await
                .expect("expected time to register");

            let calls = fixture.calls();
            assert_ne!(registered_lease(&calls[0]), registered_lease(&calls[1]));
            drop((first, second));
        }

        #[tokio::test]
        async fn should_release_a_registration_cancelled_before_drive_answered_it() {
            let fixture = Fixture::new(Registration::Stall);
            let mut registration = Box::pin(
                fixture
                    .service
                    .register_state_transition_execution_proof(&[8; 32], far_deadline()),
            );

            // Cancel the wait once Drive has taken the registration and not answered it
            tokio::select! {
                _ = &mut registration => panic!("Drive never answers this registration"),
                _ = fixture.wait_for_calls(1) => {}
            }
            drop(registration);
            fixture.wait_for_calls(2).await;

            let calls = fixture.calls();
            let lease = registered_lease(&calls[0]);
            assert_eq!(calls[1], Call::Unregister(vec![8; 32], lease));
        }

        #[tokio::test]
        async fn should_have_no_registration_to_release_when_drive_refuses_it() {
            // Drive is full, counts the lease as released already, finds the request malformed,
            // or is an older Drive without the call
            for code in [
                Code::ResourceExhausted,
                Code::FailedPrecondition,
                Code::InvalidArgument,
                Code::Unimplemented,
            ] {
                let mut fixture = Fixture::new(Registration::Refuse(code));
                let permits = Arc::new(Semaphore::new(1));
                fixture.service.execution_proof_registration_permits = Arc::clone(&permits);

                let registration = fixture
                    .service
                    .register_state_transition_execution_proof(&[9; 32], far_deadline())
                    .await;

                // No registration, its permit free at once, and nothing sent to release
                assert!(registration.is_none(), "{code:?}");
                assert_eq!(permits.available_permits(), 1, "{code:?}");
                tokio::time::sleep(Duration::from_millis(50)).await;
                assert_eq!(fixture.calls().len(), 1, "{code:?}");
            }
        }

        #[tokio::test]
        async fn should_release_a_registration_whose_error_does_not_say_drive_refused_it() {
            // A status that can follow a registration Drive took, when its answer is lost
            let fixture = Fixture::new(Registration::Refuse(Code::Unavailable));

            let registration = fixture
                .service
                .register_state_transition_execution_proof(&[17; 32], far_deadline())
                .await
                .expect("expected a registration to release");
            let lease = registered_lease(&fixture.calls()[0]);

            drop(registration);
            fixture.wait_for_calls(2).await;
            assert_eq!(fixture.calls()[1], Call::Unregister(vec![17; 32], lease));
        }

        // Only the in-memory Drive stand-in is in play, so the clock is tokio's own: the limit
        // runs out when nothing else is left to do, however busy the machine is
        #[tokio::test(start_paused = true)]
        async fn should_stop_waiting_for_a_registration_drive_does_not_answer() {
            let fixture = Fixture::new(Registration::Stall);

            let started = Instant::now();
            let registration = fixture
                .service
                .register_state_transition_execution_proof(&[10; 32], far_deadline())
                .await
                .expect("expected time to register");

            assert!(started.elapsed() < EXECUTION_PROOF_CALL_TIMEOUT + Duration::from_millis(500));
            // Drive may hold it, so it is released all the same
            drop(registration);
            fixture.wait_for_calls(2).await;
            assert!(matches!(fixture.calls()[1], Call::Unregister(..)));
        }

        #[tokio::test]
        async fn should_answer_with_drives_pair_around_the_block_of_the_transition() {
            let fixture = Fixture::with_execution_proof(pair(9, 10));
            let tx = single_item_batch_bytes();

            let response = fixture.fill_success_result(&tx, true, 10).await;

            assert_eq!(response.result, Some(WaitResult::Proof(proof_of(10))));
            assert_eq!(response.metadata, Some(metadata_at(10)));
            assert_eq!(
                response.state_before_block,
                Some(StateBeforeBlock {
                    proof: Some(proof_of(9)),
                    metadata: Some(metadata_at(9)),
                })
            );
            // Drive is asked by the transition's hash, and not for a proof of current state
            assert_eq!(
                fixture.calls(),
                vec![Call::GetExecutionProof(hash_single(&tx).to_vec())]
            );
        }

        #[tokio::test]
        async fn should_answer_with_a_proof_of_current_state_unless_asked_for_the_state_before() {
            // Drive has a pair, two blocks behind the tip, and the client did not ask for it
            let fixture = Fixture::with_execution_proof(pair(96, 97));
            let tx = single_item_batch_bytes();

            let response = fixture.fill_success_result(&tx, false, 97).await;

            assert_eq!(
                response.result,
                Some(WaitResult::Proof(proof_of(CURRENT_HEIGHT)))
            );
            assert_eq!(response.metadata, Some(metadata_at(CURRENT_HEIGHT)));
            assert_eq!(response.state_before_block, None);
            assert_eq!(fixture.calls(), vec![Call::GetProofs(tx)]);
        }

        #[tokio::test]
        async fn should_answer_with_a_proof_of_current_state_when_drive_has_no_pair() {
            for execution_proof in [Default::default(), pair(8, 9)] {
                let fixture = Fixture::with_execution_proof(execution_proof);
                let tx = single_item_batch_bytes();

                let response = fixture.fill_success_result(&tx, true, 10).await;

                assert_eq!(
                    response.result,
                    Some(WaitResult::Proof(proof_of(CURRENT_HEIGHT)))
                );
                assert_eq!(response.metadata, Some(metadata_at(CURRENT_HEIGHT)));
                assert_eq!(response.state_before_block, None);
                assert_eq!(
                    fixture.calls(),
                    vec![
                        Call::GetExecutionProof(hash_single(&tx).to_vec()),
                        Call::GetProofs(tx),
                    ]
                );
            }
        }

        #[tokio::test(start_paused = true)]
        async fn should_answer_with_a_proof_of_current_state_when_drive_does_not_answer_the_pair() {
            let fixture = Fixture::serving(RecordingDrive {
                calls: Default::default(),
                registration: Registration::Take,
                proofs_answer: ProofsAnswer::Ok,
                execution_proof: pair(9, 10),
                stall_execution_proof: true,
                unregister_gate: None,
            });
            let tx = single_item_batch_bytes();

            let started = Instant::now();
            let response = fixture.fill_success_result(&tx, true, 10).await;

            assert!(started.elapsed() < EXECUTION_PROOF_CALL_TIMEOUT + Duration::from_millis(500));
            assert_eq!(
                response.result,
                Some(WaitResult::Proof(proof_of(CURRENT_HEIGHT)))
            );
            assert_eq!(response.state_before_block, None);
        }

        #[tokio::test(start_paused = true)]
        async fn should_keep_time_for_the_proof_of_current_state_when_the_pair_lookup_stalls() {
            let fixture = Fixture::serving(RecordingDrive {
                calls: Default::default(),
                registration: Registration::Take,
                proofs_answer: ProofsAnswer::Ok,
                execution_proof: pair(9, 10),
                stall_execution_proof: true,
                unregister_gate: None,
            });
            let tx = single_item_batch_bytes();

            // Less time is left of the wait than the lookup's own limit: the event arrived late
            let deadline = Instant::now() + Duration::from_millis(800);
            let response = tokio::time::timeout_at(
                deadline,
                fixture.fill_success_result_before(&tx, true, 10, Some(deadline)),
            )
            .await
            .expect("expected an answer before the wait's deadline");

            assert_eq!(
                response.result,
                Some(WaitResult::Proof(proof_of(CURRENT_HEIGHT)))
            );
            assert_eq!(response.state_before_block, None);
        }

        #[tokio::test]
        async fn should_hold_a_registration_permit_until_its_release_with_drive_ends() {
            let gate = Arc::new(Notify::new());
            let mut fixture = Fixture::serving(RecordingDrive {
                calls: Default::default(),
                registration: Registration::Take,
                proofs_answer: ProofsAnswer::Ok,
                execution_proof: Default::default(),
                stall_execution_proof: false,
                unregister_gate: Some(Arc::clone(&gate)),
            });
            let permits = Arc::new(Semaphore::new(1));
            fixture.service.execution_proof_registration_permits = Arc::clone(&permits);

            let first = fixture
                .service
                .register_state_transition_execution_proof(&[13; 32], far_deadline())
                .await
                .expect("expected a registration");

            // While it is held no other wait registers, and Drive is not asked
            assert!(
                fixture
                    .service
                    .register_state_transition_execution_proof(&[14; 32], far_deadline())
                    .await
                    .is_none()
            );
            assert_eq!(fixture.calls().len(), 1);

            // Its release, which runs on after the wait, keeps the permit while Drive has not
            // answered it
            drop(first);
            fixture.wait_for_calls(2).await;
            assert!(
                fixture
                    .service
                    .register_state_transition_execution_proof(&[14; 32], far_deadline())
                    .await
                    .is_none()
            );
            assert_eq!(fixture.calls().len(), 2);

            // And gives it back once Drive answers
            gate.notify_one();
            tokio::time::timeout(Duration::from_secs(10), async {
                while permits.available_permits() == 0 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("expected the permit back once the release ended");

            assert!(
                fixture
                    .service
                    .register_state_transition_execution_proof(&[14; 32], far_deadline())
                    .await
                    .is_some()
            );
        }

        #[tokio::test]
        async fn should_answer_an_indexed_transaction_without_waiting_for_its_registration() {
            // Tenderdash holds the transaction, executed with an error, so the answer needs no
            // call to Drive. It answers only once Drive has the registration, which Drive never
            // acknowledges.
            let lookup_gate = Arc::new(Notify::new());
            let tenderdash = LookupTenderdash::holding_once(
                Arc::clone(&lookup_gate),
                json!({
                    "hash": "0C",
                    "height": "7",
                    "index": 0,
                    "tx_result": { "code": 1, "data": "", "info": "", "log": "" },
                    "tx": "",
                }),
            )
            .await;
            let mut fixture = Fixture::new(Registration::Stall);
            tenderdash.serve(&mut fixture.service, Duration::from_secs(30));
            let request = Request::new(WaitForStateTransitionResultRequest {
                version: Some(WaitRequestVersion::V0(
                    WaitForStateTransitionResultRequestV0 {
                        state_transition_hash: vec![15; 32],
                        prove: true,
                        request_user_balance: false,
                        prove_state_before_block: true,
                    },
                )),
            });

            // The lookup is answered once Drive has the registration, and so is every lookup
            // after it: the refusal of a wait that asked for the state before the block gets
            // a receipt, which this Tenderdash has no block for
            let answer_lookups = async {
                fixture.wait_for_calls(1).await;
                loop {
                    lookup_gate.notify_one();
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            };
            let started = Instant::now();
            let answer = tokio::select! {
                answer = fixture
                    .service
                    .wait_for_state_transition_result_impl(request) => answer,
                () = answer_lookups => unreachable!("the lookups are answered until the wait ends"),
            };
            let elapsed = started.elapsed();
            answer.expect("expected an answer");

            // A wait that waited for its registration would answer no sooner than the
            // registration's own limit, so anything under it is an answer that did not wait
            assert!(elapsed < EXECUTION_PROOF_CALL_TIMEOUT, "{elapsed:?}");

            // The registration Drive received is released
            fixture.wait_for_calls(2).await;
            let calls = fixture.calls();
            let lease = registered_lease(&calls[0]);
            assert_eq!(calls[1], Call::Unregister(vec![15; 32], lease));
        }

        #[tokio::test]
        async fn should_register_nothing_with_drive_for_an_event_that_came_before_the_wait() {
            // The block is finalized already, so the state before it can no longer be proved.
            // Drive still has the pair when an earlier wait registered the transition
            let tenderdash = LookupTenderdash::start(Duration::ZERO).await;
            let mut fixture = Fixture::new(Registration::Take);
            tenderdash.serve(&mut fixture.service, Duration::from_secs(5));
            let tx = single_item_batch_bytes();
            let hash = hash_single(&tx);
            fixture
                .service
                .websocket_client
                .publish_for_test(TransactionEvent {
                    hash: hex::encode_upper(hash),
                    height: EXECUTED_HEIGHT,
                    result: TransactionResult::Success,
                    tx: TransactionBytes::Present(tx),
                });

            fixture
                .service
                .wait_for_state_transition_result_impl(wait_v1_request(hash, true, true))
                .await
                .expect("expected the event to answer the wait");

            let calls = fixture.calls();
            assert!(
                calls.contains(&Call::GetExecutionProof(hash.to_vec())),
                "{calls:?}"
            );
            assert!(
                !calls.iter().any(|call| matches!(call, Call::Register(..))),
                "{calls:?}"
            );
        }

        #[tokio::test]
        async fn should_count_a_pending_registration_against_the_event_wait() {
            // Tenderdash misses at once, and Drive never acknowledges the registration
            let tenderdash = LookupTenderdash::start(Duration::ZERO).await;
            let mut fixture = Fixture::new(Registration::Stall);
            // Long enough that a quarter of it is the registration's whole limit, the widest
            // gap there can be between a wait that counts the registration and one that does not
            let wait_timeout = 4 * EXECUTION_PROOF_CALL_TIMEOUT;
            tenderdash.serve(&mut fixture.service, wait_timeout);
            let request = Request::new(WaitForStateTransitionResultRequest {
                version: Some(WaitRequestVersion::V0(
                    WaitForStateTransitionResultRequestV0 {
                        state_transition_hash: vec![16; 32],
                        prove: true,
                        request_user_balance: false,
                        prove_state_before_block: true,
                    },
                )),
            });

            let started = Instant::now();
            let answer = fixture
                .service
                .wait_for_state_transition_result_impl(request)
                .await;

            // The wait ends at its own timeout after the miss, not that plus the registration's
            // limit, a quarter of the wait, nor earlier when that limit runs out
            let elapsed = started.elapsed();
            assert!(
                matches!(answer, Err(DapiError::Timeout(_))),
                "expected the event timeout, got {answer:?}"
            );
            assert!(
                elapsed >= wait_timeout
                    && elapsed < wait_timeout + EXECUTION_PROOF_CALL_TIMEOUT * 3 / 4,
                "{elapsed:?}"
            );
            assert!(matches!(
                fixture.calls().first(),
                Some(Call::Register(hash, _)) if hash.as_slice() == [16; 32].as_slice()
            ));
        }

        #[tokio::test]
        async fn should_register_while_the_transaction_lookup_is_still_on_its_way() {
            // Tenderdash answers no lookup for as long as this test runs
            let tenderdash = LookupTenderdash::holding_back(Arc::new(Notify::new())).await;
            let mut fixture = Fixture::new(Registration::Take);
            tenderdash.serve(&mut fixture.service, Duration::from_secs(30));
            let request = Request::new(WaitForStateTransitionResultRequest {
                version: Some(WaitRequestVersion::V0(
                    WaitForStateTransitionResultRequestV0 {
                        state_transition_hash: vec![12; 32],
                        prove: true,
                        request_user_balance: false,
                        prove_state_before_block: true,
                    },
                )),
            });

            // The block can be finalized during the lookup, so Drive is asked before it answers
            tokio::select! {
                _ = fixture.service.wait_for_state_transition_result_impl(request) => {
                    panic!("the lookup is not answered, and no event comes")
                }
                _ = fixture.wait_for_calls(1) => {}
            }

            assert!(matches!(
                &fixture.calls()[0],
                Call::Register(hash, _) if hash == &vec![12; 32]
            ));
        }

        #[tokio::test]
        async fn should_make_no_pair_lookup_when_no_time_is_left_for_it() {
            let fixture = Fixture::serving(RecordingDrive {
                calls: Default::default(),
                registration: Registration::Take,
                proofs_answer: ProofsAnswer::Ok,
                execution_proof: pair(9, 10),
                stall_execution_proof: true,
                unregister_gate: None,
            });
            let tx = single_item_batch_bytes();

            // The client's deadline leaves no time for optional work, as with a grpc-timeout
            // shorter than the ingress layer's margin
            let response = fixture
                .fill_success_result_before(&tx, true, 10, Some(Instant::now()))
                .await;

            assert_eq!(
                response.result,
                Some(WaitResult::Proof(proof_of(CURRENT_HEIGHT)))
            );
            assert_eq!(fixture.calls(), vec![Call::GetProofs(tx)]);
        }

        #[tokio::test(start_paused = true)]
        async fn should_give_a_registration_only_part_of_what_is_left_of_the_wait() {
            let fixture = Fixture::new(Registration::Stall);

            let deadline = Instant::now() + Duration::from_millis(400);
            let started = Instant::now();
            let registration = fixture
                .service
                .register_state_transition_execution_proof(&[11; 32], deadline)
                .await;

            // A quarter of the 400 ms left, not the whole second
            assert!(started.elapsed() < Duration::from_millis(250));
            assert!(registration.is_some());

            // With no time left there is nothing to register
            assert!(
                fixture
                    .service
                    .register_state_transition_execution_proof(&[12; 32], Instant::now())
                    .await
                    .is_none()
            );
        }

        fn multi_item_batch() -> StateTransition {
            use dpp::prelude::Identifier;
            use dpp::state_transition::batch_transition::batched_transition::BatchedTransition;
            use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransition;
            use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
            use dpp::state_transition::batch_transition::document_base_transition::v0::DocumentBaseTransitionV0;
            use dpp::state_transition::batch_transition::document_delete_transition::{
                DocumentDeleteTransition, DocumentDeleteTransitionV0,
            };
            use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};

            let make_delete = |id_byte: u8, nonce: u64| {
                BatchedTransition::Document(DocumentTransition::Delete(
                    DocumentDeleteTransition::V0(DocumentDeleteTransitionV0 {
                        base: DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
                            id: Identifier::new([id_byte; 32]),
                            identity_contract_nonce: nonce,
                            document_type_name: "note".to_string(),
                            data_contract_id: Identifier::new([4u8; 32]),
                        }),
                    }),
                ))
            };
            StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
                owner_id: Identifier::new([7u8; 32]),
                transitions: vec![make_delete(1, 1), make_delete(2, 2)],
                ..Default::default()
            }))
        }

        fn multi_item_batch_bytes() -> Vec<u8> {
            multi_item_batch()
                .serialize_to_bytes()
                .expect("multi-item batch serializes")
        }

        fn single_item_batch_bytes() -> Vec<u8> {
            use dpp::prelude::Identifier;
            use dpp::serialization::PlatformSerializable;
            use dpp::state_transition::StateTransition;
            use dpp::state_transition::batch_transition::batched_transition::BatchedTransition;
            use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransition;
            use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
            use dpp::state_transition::batch_transition::document_base_transition::v0::DocumentBaseTransitionV0;
            use dpp::state_transition::batch_transition::document_delete_transition::{
                DocumentDeleteTransition, DocumentDeleteTransitionV0,
            };
            use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};

            StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
                owner_id: Identifier::new([7u8; 32]),
                transitions: vec![BatchedTransition::Document(DocumentTransition::Delete(
                    DocumentDeleteTransition::V0(DocumentDeleteTransitionV0 {
                        base: DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
                            id: Identifier::new([1u8; 32]),
                            identity_contract_nonce: 1,
                            document_type_name: "note".to_string(),
                            data_contract_id: Identifier::new([4u8; 32]),
                        }),
                    }),
                ))],
                ..Default::default()
            }))
            .serialize_to_bytes()
            .expect("single-item batch serializes")
        }

        fn wait_v1_request(
            hash: [u8; 32],
            prove: bool,
            prove_state_before_block: bool,
        ) -> Request<WaitForStateTransitionResultRequest> {
            Request::new(WaitForStateTransitionResultRequest {
                version: Some(WaitRequestVersion::V1(
                    WaitForStateTransitionResultRequestV1 {
                        state_transition_hash: hash.to_vec(),
                        prove,
                        request_user_balance: false,
                        prove_state_before_block,
                    },
                )),
            })
        }

        fn wait_v0_request(
            hash: [u8; 32],
            prove: bool,
        ) -> Request<WaitForStateTransitionResultRequest> {
            Request::new(WaitForStateTransitionResultRequest {
                version: Some(WaitRequestVersion::V0(
                    WaitForStateTransitionResultRequestV0 {
                        state_transition_hash: hash.to_vec(),
                        prove,
                        request_user_balance: false,
                        prove_state_before_block: false,
                    },
                )),
            })
        }

        fn split_version() -> PlatformVersion {
            let mut version = PlatformVersion::latest().clone();
            version.consensus.segregated_witness_active = true;
            let serialization = &mut version.dpp.state_transition_serialization_versions;
            serialization.split_form = Some(FeatureVersionBounds {
                min_version: 0,
                max_version: 0,
                default_current_version: 0,
            });
            version
        }

        fn split_tx(multi: bool) -> Vec<u8> {
            let mut transition = if multi {
                multi_item_batch()
            } else {
                StateTransition::IdentityUpdate(
                    IdentityUpdateTransitionV0 {
                        identity_id: [7; 32].into(),
                        disable_public_keys: vec![2],
                        ..Default::default()
                    }
                    .into(),
                )
            };
            transition.set_signature(vec![7; 65].into());
            RawStateTransition::split(&transition, None, &split_version())
                .unwrap()
                .transaction
        }

        async fn wait_for_split(
            fixture: &mut Fixture,
            tx: &[u8],
            streamed: bool,
            version: WaitResponseVersion,
            prove: bool,
        ) -> WaitResponseProtoVersion {
            let hash = hash_single(tx);
            let lookup = if streamed {
                Lookup::Missing
            } else {
                indexed(tx, EXECUTED_HEIGHT, 0, "")
            };
            let tenderdash =
                LookupTenderdash::answering_in_turn(vec![lookup, Lookup::Missing]).await;
            tenderdash.serve(&mut fixture.service, Duration::from_secs(5));
            let request = match version {
                WaitResponseVersion::V0 => wait_v0_request(hash, prove),
                WaitResponseVersion::V1 => {
                    let mut request = wait_v1_request(hash, prove, false);
                    let Some(WaitRequestVersion::V1(v1)) = request.get_mut().version.as_mut()
                    else {
                        unreachable!()
                    };
                    v1.request_user_balance = true;
                    request
                }
            };
            let deliver = async {
                if streamed {
                    tenderdash.await_first_lookup().await;
                    let event = TransactionEvent {
                        hash: hex::encode_upper(hash),
                        height: EXECUTED_HEIGHT,
                        result: TransactionResult::Success,
                        tx: TransactionBytes::Present(tx.to_vec()),
                    };
                    fixture
                        .service
                        .subscriber_manager
                        .notify(StreamingEvent::PlatformTx { event })
                        .await;
                }
            };
            // Use the same split rules for constructing the transaction and reading it.
            let version = split_version();
            let (answer, ()) =
                tokio::join!(fixture.service.wait_for_result(request, &version), deliver);
            answer.unwrap().into_inner().version.unwrap()
        }

        #[tokio::test]
        async fn should_prove_committed_split_v0() {
            for streamed in [false, true] {
                let mut fixture = Fixture::new(Registration::Take);
                let tx = split_tx(false);
                let WaitResponseProtoVersion::V0(wait) =
                    wait_for_split(&mut fixture, &tx, streamed, WaitResponseVersion::V0, true)
                        .await
                else {
                    panic!("expected V0")
                };
                assert_eq!(
                    wait.result,
                    Some(WaitResult::Proof(proof_of(CURRENT_HEIGHT)))
                );
                assert_eq!(wait.metadata, Some(metadata_at(CURRENT_HEIGHT)));
                assert_eq!(fixture.calls(), vec![Call::GetProofs(tx)]);

                let WaitResponseProtoVersion::V0(wait) = wait_for_split(
                    &mut fixture,
                    &split_tx(true),
                    streamed,
                    WaitResponseVersion::V0,
                    true,
                )
                .await
                else {
                    panic!("expected V0")
                };
                assert!(
                    matches!(wait.result, Some(WaitResult::Error(err)) if err.code == Code::FailedPrecondition as u32)
                );
                assert_eq!(fixture.calls().len(), 1);
            }
        }

        #[tokio::test]
        async fn should_prove_committed_split_v1() {
            for streamed in [false, true] {
                for multi in [false, true] {
                    let mut fixture = Fixture::new(Registration::Take);
                    let tx = split_tx(multi);
                    let WaitResponseProtoVersion::V1(wait) =
                        wait_for_split(&mut fixture, &tx, streamed, WaitResponseVersion::V1, true)
                            .await
                    else {
                        panic!("expected V1")
                    };
                    assert_eq!(
                        wait.result,
                        Some(WaitV1Result::Proof(proof_of(CURRENT_HEIGHT)))
                    );
                    assert_eq!(wait.metadata, Some(metadata_at(CURRENT_HEIGHT)));
                    assert_eq!(fixture.calls(), vec![Call::GetProofs(tx)]);
                }
            }
        }

        // The balance RPC is on Drive's public Platform service, outside DriveInternal.
        fn balance_fixture() -> Fixture {
            let (client_io, server_io) = tokio::io::duplex(64 * 1024);
            let server = tokio::spawn(async move {
                let mut connection = h2::server::handshake(server_io).await.unwrap();
                while let Some(request) = connection.accept().await {
                    let (request, mut response) = request.unwrap();
                    assert!(request.uri().path().ends_with("/getIdentityBalance"));
                    let mut body = request.into_body();
                    tokio::spawn(async move {
                        let mut bytes = Vec::new();
                        while let Some(data) = body.data().await {
                            bytes.extend_from_slice(&data.unwrap());
                        }
                        let request = GetIdentityBalanceRequest::decode(&bytes[5..]).unwrap();
                        let Some(get_identity_balance_request::Version::V0(request)) =
                            request.version
                        else {
                            panic!("expected V0 balance request")
                        };
                        assert_eq!(request.id, vec![7; 32]);
                        assert!(!request.prove);
                        let reply = GetIdentityBalanceResponse {
                            version: Some(get_identity_balance_response::Version::V0(
                                GetIdentityBalanceResponseV0 {
                                    result: Some(BalanceResult::Balance(123)),
                                    metadata: Some(metadata_at(CURRENT_HEIGHT)),
                                },
                            )),
                        };
                        let headers = HttpResponse::builder()
                            .header("content-type", "application/grpc")
                            .body(())
                            .unwrap();
                        let mut stream = response.send_response(headers, false).unwrap();
                        let mut frame = vec![0];
                        frame.extend_from_slice(&(reply.encoded_len() as u32).to_be_bytes());
                        reply.encode(&mut frame).unwrap();
                        stream.send_data(frame.into(), false).unwrap();
                        let mut trailers = HeaderMap::new();
                        trailers.insert("grpc-status", HeaderValue::from_static("0"));
                        stream.send_trailers(trailers).unwrap();
                    });
                }
            });
            let traced: DriveChannel = ServiceBuilder::new()
                .layer(TraceLayer::new_for_http())
                .service(channel(client_io, "http://drive.in-memory"));
            Fixture {
                service: PlatformServiceImpl::with_test_drive(DriveClient::from_test_channel(
                    traced,
                )),
                calls: Default::default(),
                server,
            }
        }

        #[tokio::test]
        async fn should_return_the_committed_split_owner_balance_and_metadata() {
            for streamed in [false, true] {
                for multi in [false, true] {
                    let mut fixture = balance_fixture();
                    let WaitResponseProtoVersion::V1(wait) = wait_for_split(
                        &mut fixture,
                        &split_tx(multi),
                        streamed,
                        WaitResponseVersion::V1,
                        false,
                    )
                    .await
                    else {
                        panic!("expected V1")
                    };
                    assert_eq!(wait.metadata, Some(metadata_at(CURRENT_HEIGHT)));
                    assert_eq!(
                        wait.result,
                        Some(WaitV1Result::SuccessWithOwnerBalance(
                            SuccessWithOwnerBalance { owner_balance: 123 }
                        ))
                    );
                }
            }
        }

        #[tokio::test]
        async fn should_distinguish_invalid_base64_from_missing_bytes_on_both_wait_paths() {
            let hash = [8; 32];
            let invalid = "!!!bad-base64";
            let decode_error = STANDARD.decode(invalid).unwrap_err().to_string();
            for streamed in [false, true] {
                for version in [WaitResponseVersion::V0, WaitResponseVersion::V1] {
                    for (prove, balance) in [(true, false), (false, false), (false, true)] {
                        let mut fixture = Fixture::new(Registration::Take);
                        let lookup = if streamed {
                            Lookup::Missing
                        } else {
                            Lookup::Found(json!({
                                "height": "10", "tx_result": { "code": 0 }, "tx": invalid,
                            }))
                        };
                        let tenderdash = LookupTenderdash::answering_in_turn(vec![lookup]).await;
                        tenderdash.serve(&mut fixture.service, Duration::from_secs(5));
                        let mut request = match version {
                            WaitResponseVersion::V0 => wait_v0_request(hash, prove),
                            WaitResponseVersion::V1 => wait_v1_request(hash, prove, false),
                        };
                        match request.get_mut().version.as_mut().unwrap() {
                            WaitRequestVersion::V0(v0) => v0.request_user_balance = balance,
                            WaitRequestVersion::V1(v1) => v1.request_user_balance = balance,
                        }
                        let deliver = async {
                            if streamed {
                                tenderdash.await_first_lookup().await;
                                let event = TransactionEvent {
                                    hash: hex::encode_upper(hash),
                                    height: 10,
                                    result: TransactionResult::Success,
                                    tx: TransactionBytes::decode(Some(invalid)),
                                };
                                fixture
                                    .service
                                    .subscriber_manager
                                    .notify(StreamingEvent::PlatformTx { event })
                                    .await;
                            }
                        };
                        let (answer, ()) = tokio::join!(
                            fixture
                                .service
                                .wait_for_state_transition_result_impl(request),
                            deliver
                        );
                        assert!(fixture.calls().is_empty());
                        if !prove {
                            match answer.unwrap().into_inner().version.unwrap() {
                                WaitResponseProtoVersion::V0(wait) => {
                                    assert!(wait.result.is_none())
                                }
                                WaitResponseProtoVersion::V1(wait) => {
                                    assert!(wait.result.is_none())
                                }
                            }
                            continue;
                        }
                        let message = match version {
                            WaitResponseVersion::V0 => {
                                let DapiError::Status(status) = answer.unwrap_err() else {
                                    unreachable!()
                                };
                                assert_eq!(status.code(), Code::DataLoss);
                                status.message().to_owned()
                            }
                            WaitResponseVersion::V1 => {
                                let Some(WaitResponseProtoVersion::V1(wait)) =
                                    answer.unwrap().into_inner().version
                                else {
                                    unreachable!()
                                };
                                let Some(WaitV1Result::Error(error)) = wait.result else {
                                    unreachable!()
                                };
                                assert!(wait.transaction_receipt.is_none());
                                assert_eq!(error.code, Code::DataLoss as u32);
                                error.message
                            }
                        };
                        assert!(message.contains("could not be decoded"), "{message}");
                        assert!(message.ends_with(&decode_error), "{message}");
                    }
                }
            }
        }

        #[tokio::test]
        async fn should_answer_each_failure_distinctly_and_never_empty() {
            use crate::clients::{TransactionEvent, TransactionResult};
            use crate::services::streaming_service::StreamingEvent;
            use base64::Engine;
            use dpp::consensus::ConsensusError;
            use dpp::serialization::PlatformSerializableWithPlatformVersion;
            use dpp::version::PlatformVersion;

            let consensus_error_bytes = ConsensusError::DefaultError
                .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
                .expect("serialize consensus error");

            let encode_info = |item_index: Option<u32>| -> String {
                let cbor = match item_index {
                    Some(idx) => platform_value!({
                        "data": {
                            "serializedError": consensus_error_bytes.clone(),
                            ABCI_RESPONSE_INFO_ITEM_INDEX_KEY: idx,
                        }
                    }),
                    None => platform_value!({
                        "data": {
                            "serializedError": consensus_error_bytes.clone(),
                        }
                    }),
                }
                .to_cbor_buffer()
                .expect("encode cbor");
                base64::prelude::BASE64_STANDARD.encode(cbor)
            };

            let item_refusal_info = encode_info(Some(1));
            let batch_refusal_info = encode_info(None);
            let batch_bytes = multi_item_batch_bytes();
            let batch_b64 = base64::prelude::BASE64_STANDARD.encode(&batch_bytes);

            let extract_v1_error = |response: Response<WaitForStateTransitionResultResponse>| {
                let Some(WaitResponseProtoVersion::V1(v1)) = response.into_inner().version else {
                    panic!("expected V1 response");
                };
                match v1.result {
                    Some(WaitV1Result::Error(err)) => err,
                    other => panic!("expected non-empty V1 Error, got {other:?}"),
                }
            };

            // --- Indexed path ---
            // 1. Item refusal -> V1 Error with item_index == Some(1) and untouched consensus bytes
            {
                let tenderdash = LookupTenderdash::answering_in_turn(vec![
                    super::event_wait::Lookup::Found(json!({
                        "hash": "01",
                        "height": "10",
                        "index": 0,
                        "tx_result": { "code": 40001, "data": "item 1 refused", "info": item_refusal_info, "log": "" },
                        "tx": batch_b64,
                    })),
                ])
                .await;
                let mut fixture = Fixture::new(Registration::Take);
                tenderdash.serve(&mut fixture.service, Duration::from_secs(5));
                let err = extract_v1_error(
                    fixture
                        .service
                        .wait_for_state_transition_result_impl(wait_v1_request(
                            [1; 32], true, false,
                        ))
                        .await
                        .expect("indexed item refusal response"),
                );
                assert_eq!(err.code, 40001);
                assert_eq!(err.item_index, Some(1));
                assert_eq!(err.data, consensus_error_bytes);
            }

            // 2. Batch-level refusal -> V1 Error with item_index == None and untouched consensus bytes
            {
                let tenderdash = LookupTenderdash::answering_in_turn(vec![
                    super::event_wait::Lookup::Found(json!({
                        "hash": "02",
                        "height": "10",
                        "index": 0,
                        "tx_result": { "code": 10002, "data": "batch refused", "info": batch_refusal_info, "log": "" },
                        "tx": batch_b64,
                    })),
                ])
                .await;
                let mut fixture = Fixture::new(Registration::Take);
                tenderdash.serve(&mut fixture.service, Duration::from_secs(5));
                let err = extract_v1_error(
                    fixture
                        .service
                        .wait_for_state_transition_result_impl(wait_v1_request(
                            [2; 32], true, false,
                        ))
                        .await
                        .expect("indexed batch refusal response"),
                );
                assert_eq!(err.code, 10002);
                assert_eq!(err.item_index, None);
                assert_eq!(err.data, consensus_error_bytes);
            }

            // 3. Executed batch whose bytes Tenderdash did not return -> distinct non-empty DataLoss error
            {
                let tenderdash =
                    LookupTenderdash::answering_in_turn(vec![super::event_wait::Lookup::Found(
                        json!({
                            "hash": "03",
                            "height": "10",
                            "index": 0,
                            "tx_result": { "code": 0, "data": "", "info": "", "log": "" },
                            "tx": "",
                        }),
                    )])
                    .await;
                let mut fixture = Fixture::new(Registration::Take);
                tenderdash.serve(&mut fixture.service, Duration::from_secs(5));
                let err = extract_v1_error(
                    fixture
                        .service
                        .wait_for_state_transition_result_impl(wait_v1_request(
                            [3; 32], true, false,
                        ))
                        .await
                        .expect("indexed missing tx bytes response"),
                );
                assert_eq!(err.code, Code::DataLoss as u32);
                assert_eq!(err.item_index, None);
                assert!(err.data.is_empty());
                assert!(err.message.contains("Tenderdash"), "got: {}", err.message);
            }

            // 3b. Executed tx whose nonempty bytes cannot be decoded -> DataLoss before either Drive call
            {
                let undecodable_b64 = base64::prelude::BASE64_STANDARD.encode(b"not-a-transition");
                let tenderdash =
                    LookupTenderdash::answering_in_turn(vec![super::event_wait::Lookup::Found(
                        json!({
                            "hash": "05",
                            "height": "10",
                            "index": 0,
                            "tx_result": { "code": 0, "data": "", "info": "", "log": "" },
                            "tx": undecodable_b64,
                        }),
                    )])
                    .await;
                let mut fixture = Fixture::with_execution_proof(pair(9, 10));
                tenderdash.serve(&mut fixture.service, Duration::from_secs(5));
                let err = extract_v1_error(
                    fixture
                        .service
                        .wait_for_state_transition_result_impl(wait_v1_request([5; 32], true, true))
                        .await
                        .expect("indexed undecodable tx bytes response"),
                );
                assert_eq!(err.code, Code::DataLoss as u32);
                assert_eq!(err.item_index, None);
                assert!(err.data.is_empty());
                assert!(
                    err.message.contains("decoded"),
                    "expected transaction decode error, got: {}",
                    err.message
                );
                assert!(
                    fixture.calls().iter().all(|call| !matches!(
                        call,
                        Call::GetExecutionProof(_) | Call::GetProofs(_)
                    )),
                    "Drive proof lookups must not be called on undecodable bytes: {:?}",
                    fixture.calls()
                );
            }

            // 4. Prover refused / timed out / returned empty proof -> distinct non-empty V1 error
            for (answer, expected_code) in [
                (
                    ProofsAnswer::Refuse(Code::InvalidArgument, "batch proof refused".to_string()),
                    Code::InvalidArgument as u32,
                ),
                (
                    ProofsAnswer::Refuse(Code::DeadlineExceeded, "prover timed out".to_string()),
                    Code::DeadlineExceeded as u32,
                ),
                (ProofsAnswer::Empty, Code::Internal as u32),
            ] {
                let tenderdash =
                    LookupTenderdash::answering_in_turn(vec![super::event_wait::Lookup::Found(
                        json!({
                            "hash": "04",
                            "height": "10",
                            "index": 0,
                            "tx_result": { "code": 0, "data": "", "info": "", "log": "" },
                            "tx": batch_b64,
                        }),
                    )])
                    .await;
                let mut fixture = Fixture::with_proofs_answer(answer);
                tenderdash.serve(&mut fixture.service, Duration::from_secs(5));
                let err = extract_v1_error(
                    fixture
                        .service
                        .wait_for_state_transition_result_impl(wait_v1_request(
                            [4; 32], true, false,
                        ))
                        .await
                        .expect("indexed prover refusal response"),
                );
                assert_eq!(err.code, expected_code);
                assert_eq!(err.item_index, None);
                assert!(err.data.is_empty());
                assert!(
                    err.message.contains("proof"),
                    "expected prover error message, got: {}",
                    err.message
                );
            }

            // --- Streamed path ---
            let run_streamed = |hash: [u8; 32],
                                event: TransactionEvent,
                                proofs_answer: ProofsAnswer| async move {
                let tenderdash = LookupTenderdash::start(Duration::ZERO).await;
                let mut fixture = Fixture::with_proofs_answer(proofs_answer);
                tenderdash.serve(&mut fixture.service, Duration::from_secs(5));
                let deliver = async {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    fixture
                        .service
                        .subscriber_manager
                        .notify(StreamingEvent::PlatformTx { event })
                        .await;
                };
                let (answer, ()) = tokio::join!(
                    fixture
                        .service
                        .wait_for_state_transition_result_impl(wait_v1_request(hash, true, false)),
                    deliver
                );
                extract_v1_error(answer.expect("streamed response"))
            };

            let streamed_item = run_streamed(
                [11; 32],
                TransactionEvent {
                    hash: hex::encode_upper([11; 32]),
                    height: 11,
                    result: TransactionResult::Error {
                        code: 40001,
                        info: item_refusal_info,
                        data: Some("streamed item 1 refused".to_string()),
                    },
                    tx: TransactionBytes::Present(batch_bytes.clone()),
                },
                ProofsAnswer::Ok,
            )
            .await;
            assert_eq!(streamed_item.code, 40001);
            assert_eq!(streamed_item.item_index, Some(1));
            assert_eq!(streamed_item.data, consensus_error_bytes);

            let streamed_batch = run_streamed(
                [12; 32],
                TransactionEvent {
                    hash: hex::encode_upper([12; 32]),
                    height: 11,
                    result: TransactionResult::Error {
                        code: 10002,
                        info: batch_refusal_info,
                        data: Some("streamed batch refused".to_string()),
                    },
                    tx: TransactionBytes::Present(batch_bytes.clone()),
                },
                ProofsAnswer::Ok,
            )
            .await;
            assert_eq!(streamed_batch.code, 10002);
            assert_eq!(streamed_batch.item_index, None);
            assert_eq!(streamed_batch.data, consensus_error_bytes);

            let streamed_missing = run_streamed(
                [13; 32],
                TransactionEvent {
                    hash: hex::encode_upper([13; 32]),
                    height: 11,
                    result: TransactionResult::Success,
                    tx: TransactionBytes::Missing,
                },
                ProofsAnswer::Ok,
            )
            .await;
            assert_eq!(streamed_missing.code, Code::DataLoss as u32);
            assert_eq!(streamed_missing.item_index, None);
            assert!(streamed_missing.data.is_empty());

            let streamed_undecodable = run_streamed(
                [15; 32],
                TransactionEvent {
                    hash: hex::encode_upper([15; 32]),
                    height: 11,
                    result: TransactionResult::Success,
                    tx: TransactionBytes::Present(b"corrupt-tx-bytes".to_vec()),
                },
                ProofsAnswer::Ok,
            )
            .await;
            assert_eq!(streamed_undecodable.code, Code::DataLoss as u32);
            assert_eq!(streamed_undecodable.item_index, None);
            assert!(streamed_undecodable.data.is_empty());
            assert!(
                streamed_undecodable.message.contains("decoded"),
                "expected transaction decode error, got: {}",
                streamed_undecodable.message
            );

            let streamed_prover_refused = run_streamed(
                [14; 32],
                TransactionEvent {
                    hash: hex::encode_upper([14; 32]),
                    height: 11,
                    result: TransactionResult::Success,
                    tx: TransactionBytes::Present(batch_bytes),
                },
                ProofsAnswer::Refuse(Code::Unavailable, "prover unavailable".to_string()),
            )
            .await;
            assert_eq!(streamed_prover_refused.code, Code::Unavailable as u32);
            assert_eq!(streamed_prover_refused.item_index, None);
            assert!(streamed_prover_refused.data.is_empty());
            assert!(
                streamed_prover_refused
                    .message
                    .contains("prover unavailable")
            );
        }

        #[tokio::test]
        async fn should_retry_v0_wait_across_providers_when_first_provider_cannot_prove() {
            use base64::Engine;
            use dapi_grpc::platform::v0::platform_server::PlatformServer;
            use rs_dapi_client::{AddressList, DapiClient, DapiRequestExecutor, RequestSettings};
            use tokio::net::TcpListener;
            use tokio_stream::wrappers::TcpListenerStream;

            enum FirstProviderFault {
                ProverStatus(Code, &'static str),
                MissingTxBytes,
                UndecodableTxBytes,
            }

            let single_bytes = single_item_batch_bytes();
            let single_b64 = base64::prelude::BASE64_STANDARD.encode(&single_bytes);
            let bad_b64 = base64::prelude::BASE64_STANDARD.encode(b"corrupt-transition-bytes");

            for (case_idx, fault) in [
                FirstProviderFault::ProverStatus(Code::Unavailable, "prover unavailable"),
                FirstProviderFault::ProverStatus(Code::DeadlineExceeded, "prover timed out"),
                FirstProviderFault::ProverStatus(Code::Internal, "prover internal error"),
                FirstProviderFault::MissingTxBytes,
                FirstProviderFault::UndecodableTxBytes,
            ]
            .into_iter()
            .enumerate()
            {
                let hash = [40u8 + case_idx as u8; 32];
                let tx_lookup_reply = |tx_field: &str| {
                    super::event_wait::Lookup::Found(json!({
                        "hash": hex::encode_upper(hash),
                        "height": "10",
                        "index": 0,
                        "tx_result": { "code": 0, "data": "", "info": "", "log": "" },
                        "tx": tx_field,
                    }))
                };

                let failing_tx_field = match &fault {
                    FirstProviderFault::MissingTxBytes => "",
                    FirstProviderFault::UndecodableTxBytes => &bad_b64,
                    FirstProviderFault::ProverStatus(_, _) => &single_b64,
                };
                let make_failing_proofs_answer = || match &fault {
                    FirstProviderFault::ProverStatus(code, msg) => {
                        ProofsAnswer::Refuse(*code, (*msg).to_string())
                    }
                    FirstProviderFault::MissingTxBytes | FirstProviderFault::UndecodableTxBytes => {
                        ProofsAnswer::Ok
                    }
                };

                let failing_td =
                    LookupTenderdash::answering_in_turn(vec![tx_lookup_reply(failing_tx_field)])
                        .await;
                let mut failing_fixture = Fixture::with_proofs_answer(make_failing_proofs_answer());
                failing_td.serve(&mut failing_fixture.service, Duration::from_secs(5));

                let failing_listener = TcpListener::bind("127.0.0.1:0")
                    .await
                    .expect("bind failing server");
                let failing_addr = failing_listener.local_addr().expect("failing addr");
                let failing_service = failing_fixture.service.clone();
                let failing_server = tokio::spawn(async move {
                    let _ = Server::builder()
                        .add_service(PlatformServer::new(failing_service))
                        .serve_with_incoming(TcpListenerStream::new(failing_listener))
                        .await;
                });

                // First confirm directly that the failing provider answers with the expected
                // retryable gRPC transport Status (backend DeadlineExceeded maps to Unavailable
                // on V0 so legacy JS clients retry too).
                let single_list: AddressList = format!("http://{failing_addr}")
                    .parse()
                    .expect("failing address list");
                let single_client = DapiClient::new(
                    single_list,
                    RequestSettings {
                        retries: Some(0),
                        ..RequestSettings::default()
                    },
                );
                let direct_err = single_client
                    .execute(
                        wait_v0_request(hash, true).into_inner(),
                        RequestSettings {
                            retries: Some(0),
                            ..RequestSettings::default()
                        },
                    )
                    .await
                    .expect_err(
                        "failing V0 provider must return transport error, not in-band refusal",
                    );
                let expected_code = match &fault {
                    FirstProviderFault::ProverStatus(Code::DeadlineExceeded, _) => {
                        Code::Unavailable
                    }
                    FirstProviderFault::ProverStatus(code, _) => *code,
                    FirstProviderFault::MissingTxBytes | FirstProviderFault::UndecodableTxBytes => {
                        Code::DataLoss
                    }
                };
                let transport_err = match &direct_err.inner {
                    rs_dapi_client::DapiClientError::Transport(err) => err,
                    rs_dapi_client::DapiClientError::NoAvailableAddressesToRetry(err) => {
                        err.as_ref()
                    }
                    other => panic!("expected gRPC transport error, got {other:?}"),
                };
                let rs_dapi_client::transport::TransportError::Grpc(status) = transport_err;
                assert_eq!(status.code(), expected_code, "{status:?}");
                if let FirstProviderFault::ProverStatus(_, expected_detail) = &fault {
                    assert!(
                        status.message().contains(expected_detail),
                        "expected detail '{expected_detail}' in status: {status:?}"
                    );
                }
                assert!(
                    rs_dapi_client::CanRetry::can_retry(status),
                    "V0 transport failure must be retryable: {status:?}"
                );
                if matches!(
                    fault,
                    FirstProviderFault::MissingTxBytes | FirstProviderFault::UndecodableTxBytes
                ) {
                    assert!(
                        failing_fixture.calls().is_empty(),
                        "Drive prover must not be called when tx bytes are missing/undecodable"
                    );
                }

                // Now run the real WaitForStateTransitionResultRequest through DapiClient
                // with active_set_size = 1 primed to the failing provider and the healthy
                // provider on standby, confirming real provider selection and failover
                // without rebroadcasting.
                let failing_td2 =
                    LookupTenderdash::answering_in_turn(vec![tx_lookup_reply(failing_tx_field)])
                        .await;
                let mut failing_fixture2 =
                    Fixture::with_proofs_answer(make_failing_proofs_answer());
                failing_td2.serve(&mut failing_fixture2.service, Duration::from_secs(5));
                let failing_listener2 = TcpListener::bind("127.0.0.1:0")
                    .await
                    .expect("bind failing server 2");
                let failing_addr2 = failing_listener2.local_addr().expect("failing addr 2");
                let failing_service2 = failing_fixture2.service.clone();
                let failing_server2 = tokio::spawn(async move {
                    let _ = Server::builder()
                        .add_service(PlatformServer::new(failing_service2))
                        .serve_with_incoming(TcpListenerStream::new(failing_listener2))
                        .await;
                });

                let healthy_td =
                    LookupTenderdash::answering_in_turn(vec![tx_lookup_reply(&single_b64)]).await;
                let mut healthy_fixture = Fixture::with_proofs_answer(ProofsAnswer::Ok);
                healthy_td.serve(&mut healthy_fixture.service, Duration::from_secs(5));
                let healthy_listener = TcpListener::bind("127.0.0.1:0")
                    .await
                    .expect("bind healthy server");
                let healthy_addr = healthy_listener.local_addr().expect("healthy addr");
                let healthy_service = healthy_fixture.service.clone();
                let healthy_server = tokio::spawn(async move {
                    let _ = Server::builder()
                        .add_service(PlatformServer::new(healthy_service))
                        .serve_with_incoming(TcpListenerStream::new(healthy_listener))
                        .await;
                });

                let failing_uri: rs_dapi_client::Uri =
                    format!("http://{failing_addr2}").parse().unwrap();
                let healthy_uri: rs_dapi_client::Uri =
                    format!("http://{healthy_addr}").parse().unwrap();
                let mut addresses = AddressList::new().with_active_set_size(1);
                addresses.add(
                    rs_dapi_client::Address::try_from(failing_uri.clone())
                        .expect("valid failing address"),
                );
                assert_eq!(
                    addresses
                        .get_live_address()
                        .expect("primed failing active slot")
                        .uri(),
                    &failing_uri
                );
                addresses.add(
                    rs_dapi_client::Address::try_from(healthy_uri.clone())
                        .expect("valid healthy address"),
                );

                let failover_client = DapiClient::new(addresses, RequestSettings::default());
                let failover_response = failover_client
                    .execute(
                        wait_v0_request(hash, true).into_inner(),
                        RequestSettings {
                            retries: Some(1),
                            ..RequestSettings::default()
                        },
                    )
                    .await
                    .expect("second provider must confirm the V0 wait without rebroadcasting");

                assert_eq!(failover_response.retries, 1);
                assert_eq!(failover_response.address.uri(), &healthy_uri);
                assert_eq!(failing_td2.lookup_count(), 1);
                assert_eq!(healthy_td.lookup_count(), 1);
                let expected_failing_drive_calls = match fault {
                    FirstProviderFault::ProverStatus(_, _) => 1,
                    FirstProviderFault::MissingTxBytes | FirstProviderFault::UndecodableTxBytes => {
                        0
                    }
                };
                assert_eq!(failing_fixture2.calls().len(), expected_failing_drive_calls);
                assert_eq!(
                    healthy_fixture.calls(),
                    vec![Call::GetProofs(single_bytes.clone())]
                );

                let Some(WaitResponseProtoVersion::V0(v0)) = failover_response.inner.version else {
                    panic!("expected V0 response from healthy provider");
                };
                assert_eq!(v0.result, Some(WaitResult::Proof(proof_of(CURRENT_HEIGHT))));
                assert_eq!(v0.metadata, Some(metadata_at(CURRENT_HEIGHT)));

                failing_server.abort();
                failing_server2.abort();
                healthy_server.abort();
            }
        }

        #[tokio::test]
        async fn should_answer_version_0_with_a_request_for_version_1() {
            use base64::Engine;

            let multi_bytes = multi_item_batch_bytes();
            let multi_b64 = base64::prelude::BASE64_STANDARD.encode(&multi_bytes);
            let single_bytes = single_item_batch_bytes();

            // 1. V0 wait on a multi-item batch with prove=true returns an explicit
            // upgrade error asking for V1 and never calls Drive's prover.
            {
                let tenderdash =
                    LookupTenderdash::answering_in_turn(vec![super::event_wait::Lookup::Found(
                        json!({
                            "hash": "21",
                            "height": "10",
                            "index": 0,
                            "tx_result": { "code": 0, "data": "", "info": "", "log": "" },
                            "tx": multi_b64,
                        }),
                    )])
                    .await;
                let mut fixture = Fixture::new(Registration::Take);
                tenderdash.serve(&mut fixture.service, Duration::from_secs(5));
                let response = fixture
                    .service
                    .wait_for_state_transition_result_impl(wait_v0_request([21; 32], true))
                    .await
                    .expect("V0 wait response");
                let Some(WaitResponseProtoVersion::V0(v0)) = response.into_inner().version else {
                    panic!("expected V0 response");
                };
                let Some(WaitResult::Error(err)) = v0.result else {
                    panic!("expected V0 Error asking for V1, got {:?}", v0.result);
                };
                assert_eq!(err.code, Code::FailedPrecondition as u32);
                assert!(
                    err.message.contains("v1"),
                    "expected upgrade message naming v1, got: {}",
                    err.message
                );
                assert!(err.data.is_empty());
                assert!(
                    fixture.calls().is_empty(),
                    "Drive prover must not be called"
                );
            }

            // 2. V1 wait on a multi-item batch that asks for the state before the
            // block returns the pair Drive made: `proof` of the block that executed
            // the batch and `state_before_block` of the one before it.
            {
                let block = receipt_block(&multi_bytes, 0);
                let drive_pair = pair_around(&block);
                let mut fixture = Fixture::with_execution_proof(drive_pair.clone());
                let _tenderdash = serve_receipt(
                    &mut fixture,
                    indexed(&multi_bytes, EXECUTED_HEIGHT, 0, ""),
                    Lookup::Batch(block),
                )
                .await;
                let response = fixture
                    .service
                    .wait_for_state_transition_result_impl(wait_v1_request(
                        hash_single(&multi_bytes),
                        true,
                        true,
                    ))
                    .await
                    .expect("V1 multi-item wait response");
                let Some(WaitResponseProtoVersion::V1(v1)) = response.into_inner().version else {
                    panic!("expected V1 response");
                };
                let (before, after) = sides(&drive_pair);
                assert_eq!(v1.result, Some(WaitV1Result::Proof(after)));
                assert_eq!(v1.metadata, Some(metadata_at(10)));
                assert_eq!(v1.state_before_block, Some(before));
                assert!(v1.transaction_receipt.is_some());
                let calls = fixture.calls();
                assert!(
                    calls.contains(&Call::GetExecutionProof(hash_single(&multi_bytes).to_vec())),
                    "expected GetExecutionProof call: {calls:?}"
                );
                assert!(
                    !calls.iter().any(|call| matches!(call, Call::GetProofs(_))),
                    "the pair holds the proof, so none of current state is asked for: {calls:?}"
                );
            }

            // 2a. Without the flag, or when Drive made no pair, the V1 wait answers a
            // multi-item batch with a proof of current state and no state before it.
            for (hash, ask, drive_has_the_pair) in
                [([25u8; 32], false, true), ([26u8; 32], true, false)]
            {
                let tenderdash =
                    LookupTenderdash::answering_in_turn(vec![super::event_wait::Lookup::Found(
                        json!({
                            "hash": hex::encode(hash),
                            "height": "10",
                            "index": 0,
                            "tx_result": { "code": 0, "data": "", "info": "", "log": "" },
                            "tx": multi_b64,
                        }),
                    )])
                    .await;
                let mut fixture = if drive_has_the_pair {
                    Fixture::with_execution_proof(pair(9, 10))
                } else {
                    Fixture::new(Registration::Take)
                };
                tenderdash.serve(&mut fixture.service, Duration::from_secs(5));
                let response = fixture
                    .service
                    .wait_for_state_transition_result_impl(wait_v1_request(hash, true, ask))
                    .await
                    .expect("V1 multi-item wait response");
                let Some(WaitResponseProtoVersion::V1(v1)) = response.into_inner().version else {
                    panic!("expected V1 response");
                };
                assert_eq!(
                    v1.result,
                    Some(WaitV1Result::Proof(proof_of(CURRENT_HEIGHT)))
                );
                assert_eq!(v1.metadata, Some(metadata_at(CURRENT_HEIGHT)));
                assert_eq!(v1.state_before_block, None);
                let calls = fixture.calls();
                assert!(calls.contains(&Call::GetProofs(multi_bytes.clone())));
                assert_eq!(
                    calls
                        .iter()
                        .any(|call| matches!(call, Call::GetExecutionProof(_))),
                    ask,
                    "the pair is asked for only when the wait asks for it: {calls:?}"
                );
            }

            // 2b. A V0 wait for a multi-item batch is refused whether or not it asks
            // for the state before the block: the pair of one travels on V1 only.
            {
                let tenderdash =
                    LookupTenderdash::answering_in_turn(vec![super::event_wait::Lookup::Found(
                        json!({
                            "hash": "27",
                            "height": "10",
                            "index": 0,
                            "tx_result": { "code": 0, "data": "", "info": "", "log": "" },
                            "tx": multi_b64,
                        }),
                    )])
                    .await;
                let mut fixture = Fixture::with_execution_proof(pair(9, 10));
                tenderdash.serve(&mut fixture.service, Duration::from_secs(5));
                let mut request = wait_v0_request([27; 32], true);
                let Some(WaitRequestVersion::V0(v0)) = &mut request.get_mut().version else {
                    unreachable!()
                };
                v0.prove_state_before_block = true;
                let response = fixture
                    .service
                    .wait_for_state_transition_result_impl(request)
                    .await
                    .expect("V0 wait response");
                let Some(WaitResponseProtoVersion::V0(v0)) = response.into_inner().version else {
                    panic!("expected V0 response");
                };
                let Some(WaitResult::Error(err)) = &v0.result else {
                    panic!("expected V0 Error asking for V1, got {:?}", v0.result);
                };
                assert_eq!(err.code, Code::FailedPrecondition as u32);
                assert_eq!(v0.state_before_block, None);
                let calls = fixture.calls();
                assert!(
                    !calls.iter().any(|call| matches!(
                        call,
                        Call::GetExecutionProof(_) | Call::GetProofs(_)
                    )),
                    "a refused V0 wait asks Drive for no proof: {calls:?}"
                );
            }

            // 3. V1 wait on a single-item transition returns `proof` (and
            // `state_before_block` when requested), matching V0.
            {
                let block = receipt_block(&single_bytes, 0);
                let drive_pair = pair_around(&block);
                let mut fixture = Fixture::with_execution_proof(drive_pair.clone());
                let _tenderdash = serve_receipt(
                    &mut fixture,
                    indexed(&single_bytes, EXECUTED_HEIGHT, 0, ""),
                    Lookup::Batch(block),
                )
                .await;
                let response = fixture
                    .service
                    .wait_for_state_transition_result_impl(wait_v1_request(
                        hash_single(&single_bytes),
                        true,
                        true,
                    ))
                    .await
                    .expect("V1 single-item wait response");
                let Some(WaitResponseProtoVersion::V1(v1)) = response.into_inner().version else {
                    panic!("expected V1 response");
                };
                let (before, after) = sides(&drive_pair);
                assert_eq!(v1.result, Some(WaitV1Result::Proof(after)));
                assert_eq!(v1.metadata, Some(metadata_at(10)));
                assert_eq!(v1.state_before_block, Some(before));
                let calls = fixture.calls();
                assert!(
                    calls.contains(&Call::GetExecutionProof(
                        hash_single(&single_bytes).to_vec()
                    )),
                    "expected GetExecutionProof call: {calls:?}"
                );
                assert!(
                    !calls.iter().any(|call| matches!(call, Call::GetProofs(_))),
                    "single-item execution proof pair should avoid GetProofs: {calls:?}"
                );
            }
        }

        #[test]
        fn should_ask_drive_whether_a_batch_is_multi_item() {
            use dpp::prelude::Identifier;
            use dpp::serialization::PlatformSerializable;
            use dpp::state_transition::StateTransition;
            use dpp::state_transition::batch_transition::batched_transition::document_delete_transition::DocumentDeleteTransitionV0;
            use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransition;
            use dpp::state_transition::batch_transition::document_base_transition::DocumentBaseTransition;
            use dpp::state_transition::batch_transition::document_base_transition::v0::DocumentBaseTransitionV0;
            use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV0};

            // A V0-wire batch with 2 items has `transitions_len() == 2`, yet Drive's
            // merged multi-item proof predicate applies only to V1 batches.
            let make_doc = |byte: u8| {
                DocumentTransition::Delete(
                    DocumentDeleteTransitionV0 {
                        base: DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
                            id: Identifier::new([byte; 32]),
                            identity_contract_nonce: u64::from(byte),
                            document_type_name: "note".to_string(),
                            data_contract_id: Identifier::new([4u8; 32]),
                        }),
                    }
                    .into(),
                )
            };
            let v0_two_item = StateTransition::Batch(BatchTransition::V0(BatchTransitionV0 {
                owner_id: Identifier::new([1u8; 32]),
                transitions: vec![make_doc(1), make_doc(2)],
                ..Default::default()
            }))
            .serialize_to_bytes()
            .expect("serialize V0 two-item batch");

            assert!(
                !classify_multi_item_batch(&v0_two_item, PlatformVersion::latest())
                    .expect("classify V0 two-item batch"),
                "V0 batch with 2 items must not be classified as a Drive merged multi-item batch"
            );
            assert!(
                classify_multi_item_batch(&multi_item_batch_bytes(), PlatformVersion::latest())
                    .expect("classify V1 two-item batch"),
                "V1 batch with 2 items must be classified as multi-item"
            );
            assert!(
                !classify_multi_item_batch(&single_item_batch_bytes(), PlatformVersion::latest())
                    .expect("classify V1 single-item batch"),
                "V1 batch with 1 item must not be classified as multi-item"
            );
        }

        const EXECUTED_HEIGHT: u64 = 10;

        /// Tenderdash's batch of three RPC results, with the requested transaction
        /// second in the block and a real threshold signature over the header.
        fn receipt_block(tx: &[u8], code: u32) -> Value {
            receipt_block_with_first(&[1], tx, code)
        }

        fn receipt_block_with_first(first: &[u8], tx: &[u8], code: u32) -> Value {
            let hashes = [hash_single(first).to_vec(), hash_single(tx).to_vec()];
            let results = [
                BlockTxResult::default(),
                BlockTxResult {
                    code,
                    data: STANDARD.encode([2, 3]),
                    gas_used: 456,
                },
            ];
            let mut commit = tenderdash_commit_json(EXECUTED_HEIGHT, &hashes, &results);
            let mut proof = signed_block_proof(
                EXECUTED_HEIGHT,
                serde_json::from_value(commit.clone()).unwrap(),
                QUORUM_TYPE,
            )
            .unwrap();
            proof.quorum_hash = QUORUM_HASH.to_vec();
            sign(&mut proof);
            let signed = &mut commit["signed_header"];
            signed["commit"]["quorum_hash"] = hex::encode_upper(QUORUM_HASH).into();
            signed["commit"]["threshold_block_signature"] = STANDARD.encode(proof.signature).into();
            json!({
                "block": {
                    "block_id": signed["commit"]["block_id"],
                    "block": { "header": signed["header"], "data": { "txs": [STANDARD.encode(first), STANDARD.encode(tx)] } },
                },
                "block_results": {
                    "height": EXECUTED_HEIGHT.to_string(),
                    "txs_results": [{}, {"code": code, "data": results[1].data, "gas_used": "456"}],
                },
                "commit": commit,
            })
        }

        fn indexed(tx: &[u8], height: u64, code: u32, info: &str) -> Lookup {
            Lookup::Found(json!({
                "hash": hex::encode_upper(hash_single(tx)),
                "height": height.to_string(),
                "index": 1,
                "tx_result": { "code": code, "info": info },
                "tx": STANDARD.encode(tx),
            }))
        }

        async fn serve_receipt(
            fixture: &mut Fixture,
            lookup: Lookup,
            batch: Lookup,
        ) -> LookupTenderdash {
            let tenderdash = LookupTenderdash::answering_in_turn(vec![
                lookup,
                Lookup::Found(json!({"quorum_type": QUORUM_TYPE})),
                batch,
            ])
            .await;
            tenderdash.serve(&mut fixture.service, Duration::from_secs(5));
            tenderdash
        }

        /// The block `receipt_block` serves, as the proof a receipt carries of it.
        fn block_proof_of(block: &Value) -> TenderdashBlockProof {
            signed_block_proof(
                EXECUTED_HEIGHT,
                serde_json::from_value(block["commit"].clone()).unwrap(),
                QUORUM_TYPE,
            )
            .unwrap()
        }

        /// The pair Drive makes around the block `receipt_block` serves: the state the block
        /// left, signed under that block's id, and the state the block before it left,
        /// signed under the id the block's header follows.
        fn pair_around(block: &Value) -> GetStateTransitionExecutionProofResponse {
            let (before, after) = state_proofs_around(&block_proof_of(block));
            let mut pair = pair(EXECUTED_HEIGHT - 1, EXECUTED_HEIGHT);
            let side = |side: &mut Option<StateAtBlock>, named: Proof| {
                side.as_mut().unwrap().proof.as_mut().unwrap().block_id_hash = named.block_id_hash;
            };
            side(&mut pair.before, before);
            side(&mut pair.after, after);
            pair
        }

        /// The two sides of Drive's pair as a wait answers with them.
        fn sides(pair: &GetStateTransitionExecutionProofResponse) -> (StateBeforeBlock, Proof) {
            let before = pair.before.clone().unwrap();
            (
                StateBeforeBlock {
                    proof: before.proof,
                    metadata: before.metadata,
                },
                pair.after.clone().unwrap().proof.unwrap(),
            )
        }

        fn wait_v0_pair_request(hash: [u8; 32]) -> Request<WaitForStateTransitionResultRequest> {
            let mut request = wait_v0_request(hash, true);
            let Some(WaitRequestVersion::V0(v0)) = &mut request.get_mut().version else {
                unreachable!()
            };
            v0.prove_state_before_block = true;
            request
        }

        /// What a client checks: the receipt against the bytes it sent, beside the pair.
        fn verified_inclusion(
            tx: &[u8],
            response: &WaitForStateTransitionResultResponse,
        ) -> VerifiedTransactionReceipt {
            verify_wait_inclusion(tx, response, &TestQuorum::new())
                .expect("a client accepts the answer")
                .expect("the answer proves the transition's inclusion")
        }

        #[tokio::test]
        async fn should_prove_inclusion_on_a_version_0_answer_that_carries_the_state_before_the_block()
         {
            let tx = single_item_batch_bytes();
            let block = receipt_block(&tx, 0);
            let drive_pair = pair_around(&block);
            let mut fixture = Fixture::with_execution_proof(drive_pair.clone());
            let tenderdash = serve_receipt(
                &mut fixture,
                indexed(&tx, EXECUTED_HEIGHT, 0, ""),
                Lookup::Batch(block.clone()),
            )
            .await;

            let response = fixture
                .service
                .wait_for_state_transition_result_impl(wait_v0_pair_request(hash_single(&tx)))
                .await
                .unwrap()
                .into_inner();

            let Some(WaitResponseProtoVersion::V0(wait)) = &response.version else {
                unreachable!()
            };
            let (before, after) = sides(&drive_pair);
            assert_eq!(wait.result, Some(WaitResult::Proof(after)));
            assert_eq!(wait.metadata, Some(metadata_at(EXECUTED_HEIGHT)));
            assert_eq!(wait.state_before_block, Some(before));
            // The header, the block id and the two paths, and none of the block's
            // transactions
            let receipt = wait.transaction_receipt.as_ref().unwrap();
            assert_eq!(receipt.block_proof, {
                let mut proof = block_proof_of(&block);
                proof.quorum_hash = QUORUM_HASH.to_vec();
                sign(&mut proof);
                Some(proof)
            });
            let paths = receipt.transaction_proof.as_ref().unwrap();
            assert_eq!((paths.index, paths.total), (1, 2));
            assert_eq!(paths.transaction_path.len(), 1);
            assert_eq!(paths.result_path.len(), 1);
            assert!(receipt.encoded_len() < 1024, "{}", receipt.encoded_len());

            let verified = verified_inclusion(&tx, &response);
            assert_eq!(verified.height, EXECUTED_HEIGHT);
            assert_eq!((verified.code, verified.gas_used), (0, 456));
            // The transaction lookup, the quorum type and the block
            assert_eq!(tenderdash.lookups(), 3);
        }

        #[tokio::test]
        async fn should_prove_the_code_of_a_paid_refusal_on_a_version_0_answer_that_asked_for_the_state_before_the_block()
         {
            let tx = single_item_batch_bytes();
            let code = 40001;
            let mut fixture = Fixture::new(Registration::Take);
            let _tenderdash = serve_receipt(
                &mut fixture,
                indexed(&tx, EXECUTED_HEIGHT, code, ""),
                Lookup::Batch(receipt_block(&tx, code)),
            )
            .await;

            let response = fixture
                .service
                .wait_for_state_transition_result_impl(wait_v0_pair_request(hash_single(&tx)))
                .await
                .unwrap()
                .into_inner();

            let Some(WaitResponseProtoVersion::V0(wait)) = &response.version else {
                unreachable!()
            };
            assert!(matches!(&wait.result, Some(WaitResult::Error(error)) if error.code == code));
            assert_eq!(wait.state_before_block, None);
            assert_eq!(verified_inclusion(&tx, &response).code, code);
        }

        /// A node that has the pair and cannot put the receipt of its block beside it hands
        /// out the proof of that block alone, on either version.
        #[tokio::test]
        async fn should_not_hand_out_the_state_before_the_block_without_the_receipt_of_that_block()
        {
            let tx = single_item_batch_bytes();
            let block = receipt_block(&tx, 0);
            let drive_pair = pair_around(&block);
            let (_, after) = sides(&drive_pair);
            // Drive's pair is around another block than the one Tenderdash holds the
            // transition in: the receipt is not of the block the proof is of, so it is left
            // out too
            let mut another = drive_pair.clone();
            let after_side = another.after.as_mut().unwrap().proof.as_mut().unwrap();
            after_side.block_id_hash[0] ^= 1;
            let (_, another_after) = sides(&another);
            // Drive's proof is of Tenderdash's block, and its state before the block is not of
            // the block that block follows: the receipt stays, beside the proof of its block
            let mut another_before = drive_pair.clone();
            let before_side = another_before
                .before
                .as_mut()
                .unwrap()
                .proof
                .as_mut()
                .unwrap();
            before_side.block_id_hash[0] ^= 1;

            for v1 in [false, true] {
                for (pair, batch, expected, receipt) in [
                    // No block data
                    (&drive_pair, Lookup::Batch(json!({})), &after, false),
                    (
                        &another,
                        Lookup::Batch(block.clone()),
                        &another_after,
                        false,
                    ),
                    (&another_before, Lookup::Batch(block.clone()), &after, true),
                ] {
                    let mut fixture = Fixture::with_execution_proof(pair.clone());
                    let _tenderdash =
                        serve_receipt(&mut fixture, indexed(&tx, EXECUTED_HEIGHT, 0, ""), batch)
                            .await;
                    let hash = hash_single(&tx);
                    let request = if v1 {
                        wait_v1_request(hash, true, true)
                    } else {
                        wait_v0_pair_request(hash)
                    };

                    let response = fixture
                        .service
                        .wait_for_state_transition_result_impl(request)
                        .await
                        .unwrap()
                        .into_inner();

                    let (proof, metadata, state_before_block, has_receipt) = match &response.version
                    {
                        Some(WaitResponseProtoVersion::V0(wait)) => (
                            match &wait.result {
                                Some(WaitResult::Proof(proof)) => proof,
                                other => panic!("expected a proof, got {other:?}"),
                            },
                            &wait.metadata,
                            &wait.state_before_block,
                            wait.transaction_receipt.is_some(),
                        ),
                        Some(WaitResponseProtoVersion::V1(wait)) => (
                            match &wait.result {
                                Some(WaitV1Result::Proof(proof)) => proof,
                                other => panic!("expected a proof, got {other:?}"),
                            },
                            &wait.metadata,
                            &wait.state_before_block,
                            wait.transaction_receipt.is_some(),
                        ),
                        None => unreachable!(),
                    };
                    // Still the proof of the block that executed the transition
                    assert_eq!(proof, expected);
                    assert_eq!(metadata, &Some(metadata_at(EXECUTED_HEIGHT)));
                    assert_eq!(state_before_block, &None);
                    assert_eq!(has_receipt, receipt);
                    // What is left is an answer a client accepts
                    assert_eq!(
                        verify_wait_inclusion(&tx, &response, &TestQuorum::new())
                            .unwrap()
                            .is_some(),
                        receipt
                    );
                }
            }
        }

        /// The two sides of Drive's pair as a wait answers a paid refusal with them: the
        /// state after the block in the field of its own, since the answer's result is the
        /// error.
        fn refusal_sides(
            pair: &GetStateTransitionExecutionProofResponse,
        ) -> (StateBeforeBlock, StateAfterBlock) {
            let (before, _) = sides(pair);
            let after = pair.after.clone().unwrap();
            (
                before,
                StateAfterBlock {
                    proof: after.proof,
                    metadata: after.metadata,
                },
            )
        }

        /// The event Tenderdash sends of `hash` in the block at [`EXECUTED_HEIGHT`], refused
        /// with `code` after its signer paid. It carries no transaction bytes: a refusal's
        /// pair is looked up by the hash the wait asked for.
        fn refusal_event(hash: [u8; 32], code: u32) -> TransactionEvent {
            TransactionEvent {
                hash: hex::encode_upper(hash),
                height: EXECUTED_HEIGHT,
                result: TransactionResult::Error {
                    code,
                    info: String::new(),
                    data: None,
                },
                tx: TransactionBytes::Missing,
            }
        }

        /// A version 1 wait for a paid refusal that asked for the state before the block
        /// answers with the error, the receipt, and both sides of the pair Drive proved
        /// around the refusal's block, whether the refusal is found indexed or arrives as an
        /// event.
        #[tokio::test]
        async fn should_answer_a_paid_refusal_with_both_sides_of_the_pair_beside_its_receipt() {
            let tx = single_item_batch_bytes();
            let hash = hash_single(&tx);
            let code = 40001;
            let block = receipt_block(&tx, code);
            let drive_pair = pair_around(&block);
            let (before, after) = refusal_sides(&drive_pair);

            for streamed in [false, true] {
                let mut fixture = Fixture::with_execution_proof(drive_pair.clone());
                let lookup = if streamed {
                    Lookup::Missing
                } else {
                    indexed(&tx, EXECUTED_HEIGHT, code, "")
                };
                let tenderdash =
                    serve_receipt(&mut fixture, lookup, Lookup::Batch(block.clone())).await;
                let deliver = async {
                    if streamed {
                        tenderdash.await_first_lookup().await;
                        fixture
                            .service
                            .subscriber_manager
                            .notify(StreamingEvent::PlatformTx {
                                event: refusal_event(hash, code),
                            })
                            .await;
                    }
                };

                let (response, ()) = tokio::join!(
                    fixture
                        .service
                        .wait_for_state_transition_result_impl(wait_v1_request(hash, true, true)),
                    deliver
                );
                let response = response.unwrap().into_inner();

                let Some(WaitResponseProtoVersion::V1(wait)) = &response.version else {
                    unreachable!()
                };
                // The refusal as it always was: the error, no proof and no metadata of its own
                assert!(
                    matches!(&wait.result, Some(WaitV1Result::Error(error)) if error.code == code)
                );
                assert_eq!(wait.metadata, None);
                // And both sides of the pair around its block
                assert_eq!(wait.state_before_block, Some(before.clone()));
                assert_eq!(wait.state_after_block, Some(after.clone()));
                assert_eq!(
                    after.metadata.as_ref().map(|metadata| metadata.height),
                    Some(EXECUTED_HEIGHT)
                );

                // A client accepts the receipt beside the pair: its block is the one between
                // the two proofs, and it proves the code of the refusal
                let verified = verified_inclusion(&tx, &response);
                assert_eq!(verified.height, EXECUTED_HEIGHT);
                assert_eq!((verified.code, verified.gas_used), (code, 456));

                // Drive was asked for the pair by the hash the wait named, and for no proof
                // of current state: a refusal has none
                let calls = fixture.calls();
                assert!(
                    calls.contains(&Call::GetExecutionProof(hash.to_vec())),
                    "{calls:?}"
                );
                assert!(
                    !calls.iter().any(|call| matches!(call, Call::GetProofs(_))),
                    "{calls:?}"
                );
            }
        }

        /// A node that has the pair of a refusal and cannot put the receipt of its block
        /// beside it hands out neither side: the refusal is answered as one without a pair.
        #[tokio::test]
        async fn should_not_hand_out_either_side_of_the_pair_of_a_refusal_without_the_receipt_of_that_block()
         {
            let tx = single_item_batch_bytes();
            let hash = hash_single(&tx);
            let code = 40001;
            let block = receipt_block(&tx, code);
            let drive_pair = pair_around(&block);
            // Drive's pair is around another block than the one Tenderdash holds the
            // transition in
            let mut another = drive_pair.clone();
            let after_side = another.after.as_mut().unwrap().proof.as_mut().unwrap();
            after_side.block_id_hash[0] ^= 1;
            // Drive's state after the block is of Tenderdash's block, and its state before
            // the block is not of the block that block follows
            let mut another_before = drive_pair.clone();
            let before_side = another_before
                .before
                .as_mut()
                .unwrap()
                .proof
                .as_mut()
                .unwrap();
            before_side.block_id_hash[0] ^= 1;
            // Drive has one side only
            let mut one_side = drive_pair.clone();
            one_side.after = None;

            for (case, pair, batch, receipt, asked_drive) in [
                // No block data: without a receipt Drive is not even asked for the pair
                (
                    "no block data",
                    &drive_pair,
                    Lookup::Batch(json!({})),
                    false,
                    false,
                ),
                (
                    "a pair around another block",
                    &another,
                    Lookup::Batch(block.clone()),
                    true,
                    true,
                ),
                (
                    "a state before another block",
                    &another_before,
                    Lookup::Batch(block.clone()),
                    true,
                    true,
                ),
                (
                    "one side of a pair",
                    &one_side,
                    Lookup::Batch(block.clone()),
                    true,
                    true,
                ),
            ] {
                let mut fixture = Fixture::with_execution_proof(pair.clone());
                let _tenderdash =
                    serve_receipt(&mut fixture, indexed(&tx, EXECUTED_HEIGHT, code, ""), batch)
                        .await;

                let response = fixture
                    .service
                    .wait_for_state_transition_result_impl(wait_v1_request(hash, true, true))
                    .await
                    .unwrap()
                    .into_inner();

                let Some(WaitResponseProtoVersion::V1(wait)) = &response.version else {
                    unreachable!()
                };
                assert!(
                    matches!(&wait.result, Some(WaitV1Result::Error(error)) if error.code == code),
                    "{case}"
                );
                // Neither side, never one without the other
                assert_eq!(wait.state_before_block, None, "{case}");
                assert_eq!(wait.state_after_block, None, "{case}");
                // The receipt of a refusal stands on its own, when there is one
                assert_eq!(wait.transaction_receipt.is_some(), receipt, "{case}");
                assert_eq!(
                    fixture
                        .calls()
                        .contains(&Call::GetExecutionProof(hash.to_vec())),
                    asked_drive,
                    "{case}"
                );
                // What is left is an answer a client accepts
                assert_eq!(
                    verify_wait_inclusion(&tx, &response, &TestQuorum::new())
                        .unwrap()
                        .map(|verified| verified.code),
                    receipt.then_some(code),
                    "{case}"
                );
            }
        }

        /// A refusal is answered as before for a wait that did not ask for the state before
        /// the block, and for a version 0 wait, whose answer has no place for the state after
        /// it: Drive is not asked for the pair.
        #[tokio::test]
        async fn should_not_look_up_the_pair_of_a_refusal_for_a_wait_that_did_not_ask_or_a_version_0_wait()
         {
            let tx = single_item_batch_bytes();
            let hash = hash_single(&tx);
            let code = 40001;
            let block = receipt_block(&tx, code);

            for (case, request) in [
                (
                    "no state before the block",
                    wait_v1_request(hash, true, false),
                ),
                ("no proof", wait_v1_request(hash, false, true)),
                ("version 0", wait_v0_pair_request(hash)),
            ] {
                let mut fixture = Fixture::with_execution_proof(pair_around(&block));
                let _tenderdash = serve_receipt(
                    &mut fixture,
                    indexed(&tx, EXECUTED_HEIGHT, code, ""),
                    Lookup::Batch(block.clone()),
                )
                .await;

                let response = fixture
                    .service
                    .wait_for_state_transition_result_impl(request)
                    .await
                    .unwrap()
                    .into_inner();

                let (state_before_block, state_after_block) = match &response.version {
                    Some(WaitResponseProtoVersion::V0(wait)) => {
                        assert!(
                            matches!(&wait.result, Some(WaitResult::Error(error)) if error.code == code),
                            "{case}"
                        );
                        (&wait.state_before_block, &None)
                    }
                    Some(WaitResponseProtoVersion::V1(wait)) => {
                        assert!(
                            matches!(&wait.result, Some(WaitV1Result::Error(error)) if error.code == code),
                            "{case}"
                        );
                        (&wait.state_before_block, &wait.state_after_block)
                    }
                    None => unreachable!(),
                };
                assert_eq!(state_before_block, &None, "{case}");
                assert_eq!(state_after_block, &None, "{case}");
                assert!(
                    !fixture
                        .calls()
                        .iter()
                        .any(|call| matches!(call, Call::GetExecutionProof(_))),
                    "{case}: {:?}",
                    fixture.calls()
                );
                // The receipt proves the refusal, as it did
                assert_eq!(verified_inclusion(&tx, &response).code, code, "{case}");
            }
        }

        #[tokio::test]
        async fn should_attach_a_verifiable_receipt_to_a_success_and_to_a_paid_refusal() {
            let info = STANDARD.encode(
                platform_value!({
                    "data": { ABCI_RESPONSE_INFO_ITEM_INDEX_KEY: 1u32 }
                })
                .to_cbor_buffer()
                .unwrap(),
            );
            for (tx, code) in [
                (single_item_batch_bytes(), 0),
                (multi_item_batch_bytes(), 0),
                (multi_item_batch_bytes(), 40001),
            ] {
                for streamed in [false, true] {
                    let mut fixture = Fixture::new(Registration::Take);
                    let lookup = if streamed {
                        Lookup::Missing
                    } else {
                        indexed(&tx, EXECUTED_HEIGHT, code, &info)
                    };
                    let tenderdash = serve_receipt(
                        &mut fixture,
                        lookup,
                        Lookup::Batch(receipt_block(&tx, code)),
                    )
                    .await;
                    let hash = hash_single(&tx);
                    let deliver = async {
                        if streamed {
                            tenderdash.await_first_lookup().await;
                            let event = TransactionEvent {
                                hash: hex::encode_upper(hash),
                                height: EXECUTED_HEIGHT,
                                result: if code == 0 {
                                    TransactionResult::Success
                                } else {
                                    TransactionResult::Error {
                                        code,
                                        info: info.clone(),
                                        data: None,
                                    }
                                },
                                tx: TransactionBytes::Present(tx.clone()),
                            };
                            fixture
                                .service
                                .subscriber_manager
                                .notify(StreamingEvent::PlatformTx { event })
                                .await;
                        }
                    };
                    let (response, ()) = tokio::join!(
                        fixture
                            .service
                            .wait_for_state_transition_result_impl(wait_v1_request(
                                hash, true, false
                            )),
                        deliver
                    );
                    let response = response.unwrap().into_inner();
                    let Some(WaitResponseProtoVersion::V1(v1)) = &response.version else {
                        unreachable!()
                    };
                    if code == 0 {
                        assert_eq!(
                            v1.result,
                            Some(WaitV1Result::Proof(proof_of(CURRENT_HEIGHT)))
                        );
                        assert_eq!(fixture.calls(), [Call::GetProofs(tx.clone())]);
                    } else {
                        let Some(WaitV1Result::Error(error)) = &v1.result else {
                            unreachable!()
                        };
                        assert_eq!(error.item_index, Some(1));
                        assert!(fixture.calls().is_empty());
                    }
                    let verified =
                        verify_wait_transaction_receipt(&tx, &response, &TestQuorum::new())
                            .unwrap()
                            .unwrap();
                    assert_eq!(verified.height, EXECUTED_HEIGHT);
                    assert_eq!(verified.code, code);
                    assert_eq!(verified.gas_used, 456);
                    assert_eq!(verified.result_data, [2, 3]);
                }
            }
        }

        #[tokio::test]
        async fn should_select_the_receipt_matching_both_hash_and_result_code() {
            let tx = single_item_batch_bytes();
            let code = 40001;
            let mut fixture = Fixture::new(Registration::Take);
            // The first copy executed, but the wait reports the later paid refusal.
            let _tenderdash = serve_receipt(
                &mut fixture,
                indexed(&tx, EXECUTED_HEIGHT, code, ""),
                Lookup::Batch(receipt_block_with_first(&tx, &tx, code)),
            )
            .await;
            let response = fixture
                .service
                .wait_for_state_transition_result_impl(wait_v1_request(
                    hash_single(&tx),
                    true,
                    false,
                ))
                .await
                .unwrap()
                .into_inner();
            let verified = verify_wait_transaction_receipt(&tx, &response, &TestQuorum::new())
                .unwrap()
                .expect("the second occurrence has a matching signed result");
            assert_eq!(verified.code, code);
            assert_eq!(verified.gas_used, 456);
        }

        #[tokio::test]
        async fn should_finish_a_cold_quorum_lookup_without_reading_a_block_after_receipt_timeout()
        {
            let gate = Arc::new(Notify::new());
            let tenderdash =
                LookupTenderdash::holding_once(gate.clone(), json!({"quorum_type": QUORUM_TYPE}))
                    .await;
            let mut fixture = Fixture::new(Registration::Take);
            tenderdash.serve(&mut fixture.service, Duration::from_secs(5));
            let service = &fixture.service;
            let receipt = service
                .wait_receipt(
                    EXECUTED_HEIGHT,
                    &[8; 32],
                    0,
                    Instant::now() + Duration::from_secs(1),
                )
                .await;
            assert!(receipt.is_none());
            assert_eq!(tenderdash.lookups(), 1);
            let permits = &service.wait_receipt_permits;
            assert_eq!(
                permits.available_permits(),
                MAX_CONCURRENT_WAIT_RECEIPTS - 1
            );
            gate.notify_one();
            let _all = tokio::time::timeout(
                Duration::from_secs(5),
                permits.acquire_many(MAX_CONCURRENT_WAIT_RECEIPTS as u32),
            )
            .await
            .expect("expired receipt should skip the block batch")
            .unwrap();
            let quorum_type = tokio::time::timeout(
                Duration::from_secs(1),
                service.tenderdash_client.validator_quorum_type(),
            )
            .await
            .expect("the quorum type should be cached")
            .unwrap();
            assert_eq!(quorum_type, QUORUM_TYPE);
            assert_eq!(tenderdash.lookups(), 1);
        }

        #[tokio::test]
        async fn should_prove_the_split_form_transaction_leaf_without_a_state_proof() {
            let version = split_version();
            let mut transition = multi_item_batch();
            transition.set_signature(vec![7; 65].into());
            let raw = RawStateTransition::split(&transition, None, &version).unwrap();
            let hash = raw.id();
            let mut tx = raw.transaction;
            assert_eq!(&tx[..2], &[0xff, 0x01]);
            assert_eq!(&tx[2..34], &hash_single(raw.witness.unwrap()));
            let mut fixture = Fixture::new(Registration::Take);
            let _tenderdash = serve_receipt(
                &mut fixture,
                indexed(&tx, EXECUTED_HEIGHT, 0, ""),
                Lookup::Batch(receipt_block(&tx, 0)),
            )
            .await;
            let response = fixture
                .service
                .wait_for_state_transition_result_impl(wait_v1_request(hash, false, false))
                .await
                .unwrap()
                .into_inner();
            assert!(fixture.calls().is_empty());
            assert_eq!(
                verify_wait_transaction_receipt(&tx, &response, &TestQuorum::new())
                    .unwrap()
                    .unwrap()
                    .code,
                0
            );
            tx[2] ^= 1;
            assert!(verify_wait_transaction_receipt(&tx, &response, &TestQuorum::new()).is_err());
        }

        #[tokio::test]
        async fn should_send_no_receipt_when_no_block_holds_the_transaction() {
            let tx = single_item_batch_bytes();
            for code in [0, 10002] {
                let mut fixture = Fixture::new(Registration::Take);
                let tenderdash =
                    LookupTenderdash::answering_in_turn(vec![indexed(&tx, 0, code, "")]).await;
                tenderdash.serve(&mut fixture.service, Duration::from_secs(5));
                let response = fixture
                    .service
                    .wait_for_state_transition_result_impl(wait_v1_request(
                        hash_single(&tx),
                        false,
                        false,
                    ))
                    .await
                    .unwrap()
                    .into_inner();
                let Some(WaitResponseProtoVersion::V1(wait)) = response.version else {
                    unreachable!()
                };
                assert!(wait.transaction_receipt.is_none());
                assert_eq!(
                    matches!(wait.result, Some(WaitV1Result::Error(_))),
                    code != 0
                );
                assert_eq!(tenderdash.lookups(), 1);
            }
        }

        #[tokio::test]
        async fn should_time_out_without_reading_a_block_for_a_v1_wait() {
            let mut fixture = Fixture::new(Registration::Take);
            let tenderdash = LookupTenderdash::start(Duration::ZERO).await;
            tenderdash.serve(&mut fixture.service, Duration::from_millis(50));
            let response = fixture
                .service
                .wait_for_state_transition_result(wait_v1_request([3; 32], true, false))
                .await
                .unwrap()
                .into_inner();
            let Some(WaitResponseProtoVersion::V1(wait)) = response.version else {
                unreachable!()
            };
            assert!(matches!(wait.result, Some(WaitV1Result::Error(_))));
            assert!(wait.transaction_receipt.is_none());
            assert_eq!(tenderdash.lookups(), 1);
            assert!(fixture.calls().is_empty());
        }

        #[tokio::test]
        async fn should_make_no_receipt_calls_for_v0() {
            let tx = single_item_batch_bytes();
            for code in [0, 40001] {
                let mut fixture = Fixture::new(Registration::Take);
                let tenderdash = LookupTenderdash::answering_in_turn(vec![indexed(
                    &tx,
                    EXECUTED_HEIGHT,
                    code,
                    "",
                )])
                .await;
                tenderdash.serve(&mut fixture.service, Duration::from_secs(5));
                let response = fixture
                    .service
                    .wait_for_state_transition_result_impl(wait_v0_request(hash_single(&tx), true))
                    .await
                    .unwrap()
                    .into_inner();
                let Some(WaitResponseProtoVersion::V0(wait)) = response.version else {
                    unreachable!()
                };
                if code == 0 {
                    assert_eq!(
                        wait.result,
                        Some(WaitResult::Proof(proof_of(CURRENT_HEIGHT)))
                    );
                } else {
                    assert!(
                        matches!(wait.result, Some(WaitResult::Error(error)) if error.code == code)
                    );
                }
                assert_eq!(tenderdash.lookups(), 1);
            }
        }

        #[tokio::test]
        async fn should_still_answer_when_tenderdash_cannot_serve_the_receipt() {
            let tx = multi_item_batch_bytes();
            for code in [0, 40001] {
                for missing in [
                    "block",
                    "block_results",
                    "commit",
                    "other transaction",
                    "wrong code",
                    "timeout",
                ] {
                    let mut block = receipt_block(&tx, code);
                    let batch = match missing {
                        "other transaction" => {
                            Lookup::Batch(receipt_block(b"another transaction", code))
                        }
                        "wrong code" => Lookup::Batch(receipt_block(&tx, code + 1)),
                        "timeout" => Lookup::Stall,
                        method => {
                            block[method] = Value::Null;
                            Lookup::Batch(block)
                        }
                    };
                    let mut fixture = Fixture::new(Registration::Take);
                    let tenderdash =
                        serve_receipt(&mut fixture, indexed(&tx, EXECUTED_HEIGHT, code, ""), batch)
                            .await;
                    let mut request = wait_v1_request(hash_single(&tx), true, false);
                    request
                        .extensions_mut()
                        .insert(IngressDeadline(Instant::now() + Duration::from_secs(1)));
                    let response = tokio::time::timeout(
                        Duration::from_secs(1),
                        fixture
                            .service
                            .wait_for_state_transition_result_impl(request),
                    )
                    .await
                    .unwrap()
                    .unwrap()
                    .into_inner();
                    let Some(WaitResponseProtoVersion::V1(wait)) = response.version else {
                        unreachable!()
                    };
                    assert!(wait.transaction_receipt.is_none());
                    if code == 0 {
                        assert_eq!(
                            wait.result,
                            Some(WaitV1Result::Proof(proof_of(CURRENT_HEIGHT)))
                        );
                    } else {
                        assert!(
                            matches!(wait.result, Some(WaitV1Result::Error(error)) if error.code == code)
                        );
                    }
                    assert_eq!(tenderdash.lookups(), 3);
                    if missing == "timeout" {
                        assert_eq!(
                            fixture.service.wait_receipt_permits.available_permits() + 1,
                            MAX_CONCURRENT_WAIT_RECEIPTS
                        );
                    }
                }
            }
        }

        #[tokio::test]
        async fn should_return_every_proof_in_the_one_proof_field() {
            let multi_bytes = multi_item_batch_bytes();
            let hash = hash_single(&multi_bytes);

            // Streamed path: V1 wait on a multi-item batch returns `WaitV1Result::Proof`
            // of the block that executed it, with the `state_before_block` Drive made
            // for it, when `prove_state_before_block` is true.
            let block = receipt_block(&multi_bytes, 0);
            let drive_pair = pair_around(&block);
            let mut fixture = Fixture::with_execution_proof(drive_pair.clone());
            let tenderdash =
                serve_receipt(&mut fixture, Lookup::Missing, Lookup::Batch(block)).await;
            let event = TransactionEvent {
                hash: hex::encode_upper(hash),
                height: 10,
                result: TransactionResult::Success,
                tx: TransactionBytes::Present(multi_bytes.clone()),
            };
            let deliver = async {
                tenderdash.await_first_lookup().await;
                tokio::time::sleep(Duration::from_millis(20)).await;
                fixture
                    .service
                    .subscriber_manager
                    .notify(StreamingEvent::PlatformTx { event })
                    .await;
            };
            let (answer, ()) = tokio::join!(
                fixture
                    .service
                    .wait_for_state_transition_result_impl(wait_v1_request(hash, true, true)),
                deliver
            );
            let Some(WaitResponseProtoVersion::V1(v1)) = answer
                .expect("streamed V1 multi-item wait response")
                .into_inner()
                .version
            else {
                panic!("expected V1 response");
            };
            let (before, after) = sides(&drive_pair);
            assert_eq!(v1.result, Some(WaitV1Result::Proof(after)));
            assert_eq!(v1.metadata, Some(metadata_at(10)));
            assert_eq!(v1.state_before_block, Some(before));
            let calls = fixture.calls();
            assert!(
                calls.contains(&Call::GetExecutionProof(hash_single(&multi_bytes).to_vec())),
                "expected GetExecutionProof call: {calls:?}"
            );
            assert!(
                !calls.iter().any(|call| matches!(call, Call::GetProofs(_))),
                "the pair holds the proof, so none of current state is asked for: {calls:?}"
            );
        }
    }

    mod event_wait {
        use super::super::TX_LOOKUP_RETRY_DELAY;
        use crate::clients::tenderdash_websocket::TransactionBytes;
        use crate::clients::{TenderdashClient, TransactionEvent, TransactionResult};
        use crate::error::DapiError;
        use crate::server::grpc::TimeoutLayer;
        use crate::services::platform_service::PlatformServiceImpl;
        use crate::services::platform_service::protobuf_request_errors::channel;
        use crate::services::streaming_service::StreamingEvent;
        use axum::routing::post;
        use axum::{Json, Router};
        use dapi_grpc::platform::v0::{
            WaitForStateTransitionResultRequest, WaitForStateTransitionResultResponse,
        };
        use dapi_grpc::platform::v0::platform_client::PlatformClient;
        use dapi_grpc::platform::v0::platform_server::PlatformServer;
        use dapi_grpc::platform::v0::wait_for_state_transition_result_request::{
            Version, WaitForStateTransitionResultRequestV0,
        };
        use dapi_grpc::platform::v0::wait_for_state_transition_result_response::Version as ResponseVersion;
        use dapi_grpc::platform::v0::wait_for_state_transition_result_response::wait_for_state_transition_result_response_v0::Result as WaitResult;
        use dapi_grpc::tonic::transport::Server;
        use dapi_grpc::tonic::{Code, Request, Response};
        use serde_json::{Value, json};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Duration;
        use tokio::net::TcpListener;
        use tokio::sync::Notify;
        use tokio::task::JoinHandle;
        use tokio_stream::StreamExt;

        /// The wait's own timeout.
        const WAIT_TIMEOUT: Duration = Duration::from_millis(1_000);

        /// What the Tenderdash stand-in answers one transaction lookup with.
        #[derive(Clone)]
        pub(super) enum Lookup {
            /// Its index does not hold the hash, in Tenderdash's own words
            Missing,
            /// It could not read its index, so the hash may be there
            Failed,
            /// This `tx` result
            Found(Value),
            /// One height's block, results and commit keyed by RPC method.
            Batch(Value),
            Stall,
        }

        /// A Tenderdash stand-in that answers every transaction lookup after a while: that it
        /// holds no such transaction, that the lookup failed, or with a transaction it holds.
        pub(super) struct LookupTenderdash {
            url: String,
            server: JoinHandle<()>,
            lookups: Arc<AtomicUsize>,
        }

        impl Drop for LookupTenderdash {
            fn drop(&mut self) {
                self.server.abort();
            }
        }

        impl LookupTenderdash {
            pub(super) async fn start(lookup_time: Duration) -> Self {
                Self::answering(lookup_time, vec![Lookup::Missing], None).await
            }

            /// Answers no lookup until `gate` is notified, then that it holds no such
            /// transaction.
            pub(super) async fn holding_back(gate: Arc<Notify>) -> Self {
                Self::answering(Duration::ZERO, vec![Lookup::Missing], Some(gate)).await
            }

            /// Answers every lookup with this `tx` result, once `gate` is notified.
            pub(super) async fn holding_once(gate: Arc<Notify>, tx: Value) -> Self {
                Self::answering(Duration::ZERO, vec![Lookup::Found(tx)], Some(gate)).await
            }

            /// Answers the lookups with `answers` in turn, and every later one with the last.
            pub(super) async fn answering_in_turn(answers: Vec<Lookup>) -> Self {
                Self::answering(Duration::ZERO, answers, None).await
            }

            /// How many lookups it has received.
            pub(super) fn lookups(&self) -> usize {
                self.lookups.load(Ordering::SeqCst)
            }

            /// Once the lookup arrives, the wait has installed its subscription.
            pub(super) async fn await_first_lookup(&self) {
                tokio::time::timeout(Duration::from_secs(5), async {
                    while self.lookups() == 0 {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .expect("expected a transaction lookup before delivering the event");
            }

            async fn answering(
                lookup_time: Duration,
                answers: Vec<Lookup>,
                gate: Option<Arc<Notify>>,
            ) -> Self {
                let lookups = Arc::new(AtomicUsize::new(0));
                let received = Arc::clone(&lookups);
                let listener = TcpListener::bind("127.0.0.1:0")
                    .await
                    .expect("slow lookup Tenderdash listener");
                let address = listener
                    .local_addr()
                    .expect("slow lookup Tenderdash address");
                let router = Router::new().route(
                    "/",
                    post(move |Json(call): Json<Value>| async move {
                        let turn = received.fetch_add(1, Ordering::SeqCst);
                        if let Some(gate) = gate {
                            gate.notified().await;
                        }
                        tokio::time::sleep(lookup_time).await;
                        // As Tenderdash words them: every error of its `tx` method starts the
                        // same way, and only a hash its index does not hold has no cause
                        let error = |cause: &str| {
                            json!({
                                "jsonrpc": "2.0",
                                "id": call["id"],
                                "error": {
                                    "code": -32603,
                                    "message": "Internal error",
                                    "data": format!("tx (0C) not found, err: {cause}"),
                                },
                            })
                        };
                        let answer = answers
                            .get(turn)
                            .or(answers.last())
                            .cloned()
                            .unwrap_or(Lookup::Missing);
                        Json(match answer {
                            Lookup::Found(tx) => {
                                json!({ "jsonrpc": "2.0", "id": call["id"], "result": tx })
                            }
                            Lookup::Batch(answers) => {
                                call.as_array().unwrap().iter().map(|request| {
                                    let method = request["method"].as_str().unwrap();
                                    json!({"jsonrpc":"2.0", "id":request["id"], "result":answers[method]})
                                }).collect()
                            }
                            Lookup::Stall => std::future::pending().await,
                            Lookup::Missing => error("%!w(<nil>)"),
                            Lookup::Failed => error("database unavailable"),
                        })
                    }),
                );
                let server = tokio::spawn(async move {
                    axum::serve(listener, router)
                        .await
                        .expect("slow lookup Tenderdash serves");
                });
                Self {
                    url: format!("http://{address}"),
                    server,
                    lookups,
                }
            }

            /// A service whose Tenderdash lookups come here, whose events the test delivers, and
            /// whose waits last `wait_timeout`.
            fn service(&self, wait_timeout: Duration) -> PlatformServiceImpl {
                let mut service = PlatformServiceImpl::without_backends();
                self.serve(&mut service, wait_timeout);
                service
            }

            pub(super) fn lookup_count(&self) -> usize {
                self.lookups.load(Ordering::SeqCst)
            }

            /// Points `service`'s Tenderdash lookups here, lets the test deliver its events, and
            /// makes its waits last `wait_timeout`.
            pub(super) fn serve(&self, service: &mut PlatformServiceImpl, wait_timeout: Duration) {
                let tenderdash = TenderdashClient::with_test_base_url(self.url.clone());
                service.websocket_client = tenderdash.websocket_client();
                service.websocket_client.set_connected_for_test();
                service.tenderdash_client = Arc::new(tenderdash);
                let mut config = (*service.config).clone();
                config.dapi.state_transition_wait_timeout = wait_timeout.as_millis() as u64;
                service.config = Arc::new(config);
            }
        }

        /// A wait for the transition with this hash that does not ask for the state before the
        /// block.
        fn unflagged_wait(hash: [u8; 32]) -> WaitForStateTransitionResultRequest {
            WaitForStateTransitionResultRequest {
                version: Some(Version::V0(WaitForStateTransitionResultRequestV0 {
                    state_transition_hash: hash.to_vec(),
                    prove: false,
                    request_user_balance: false,
                    prove_state_before_block: false,
                })),
            }
        }

        #[tokio::test]
        async fn should_end_a_wait_cut_off_by_the_client_deadline_with_deadline_exceeded() {
            let tenderdash = LookupTenderdash::start(Duration::ZERO).await;
            // The wait's own timeout is far longer than the client's deadline
            let service = tenderdash.service(Duration::from_secs(30));
            let (client_io, server_io) = tokio::io::duplex(64 * 1024);
            let server = tokio::spawn(async move {
                let incoming = tokio_stream::iter([Ok::<_, std::io::Error>(server_io)])
                    .chain(tokio_stream::pending());
                Server::builder()
                    .layer(TimeoutLayer::new(
                        Duration::from_secs(15),
                        Duration::from_secs(600),
                    ))
                    .add_service(PlatformServer::new(service))
                    .serve_with_incoming(incoming)
                    .await
                    .expect("serve the platform service");
            });
            let mut client = PlatformClient::new(channel(client_io, "http://dapi.in-memory"));
            let mut request = Request::new(unflagged_wait([4; 32]));
            request.set_timeout(Duration::from_millis(300));

            let answer = client.wait_for_state_transition_result(request).await;
            server.abort();

            // The transport's status, which clients retry, not an answer of the wait's own
            let status = answer.expect_err("expected the call to be cut off");
            assert_eq!(status.code(), Code::DeadlineExceeded, "{status:?}");
        }

        #[tokio::test]
        async fn should_give_the_event_the_whole_wait_timeout_after_a_slow_lookup() {
            let lookup_gate = Arc::new(Notify::new());
            let tenderdash = LookupTenderdash::holding_back(Arc::clone(&lookup_gate)).await;
            let service = tenderdash.service(WAIT_TIMEOUT);
            let hash = [3u8; 32];
            let request = Request::new(unflagged_wait(hash));

            // The lookup is answered once the wait's own timeout has passed counted from the
            // start of the call, and the event comes a little after that: early in the timeout
            // counted from the lookup's answer
            let deliver_event = async {
                tokio::time::sleep(WAIT_TIMEOUT).await;
                lookup_gate.notify_one();
                tokio::time::sleep(WAIT_TIMEOUT / 10).await;
                service
                    .subscriber_manager
                    .notify(StreamingEvent::PlatformTx {
                        event: TransactionEvent {
                            hash: hex::encode_upper(hash),
                            height: 5,
                            result: TransactionResult::Success,
                            tx: TransactionBytes::Missing,
                        },
                    })
                    .await;
            };
            let (answer, ()) = tokio::join!(
                service.wait_for_state_transition_result_impl(request),
                deliver_event
            );

            answer.expect("expected the event to end the wait");
        }

        /// A transaction Tenderdash holds, executed with an error, so that answering with it
        /// needs no call to Drive.
        fn failed_transaction() -> Value {
            json!({
                "hash": "0C",
                "height": "7",
                "index": 0,
                "tx_result": { "code": 1, "data": "", "info": "", "log": "" },
                "tx": "",
            })
        }

        /// The event of the transaction with this hash, executed with an error in the block at
        /// this height, so that answering with it needs no call to Drive.
        fn failed_transaction_event(hash: [u8; 32], height: u64) -> TransactionEvent {
            TransactionEvent {
                hash: hex::encode_upper(hash),
                height,
                result: TransactionResult::Error {
                    code: 1,
                    info: String::new(),
                    data: None,
                },
                tx: TransactionBytes::Missing,
            }
        }

        /// The code of the execution error a wait answered with.
        fn execution_error_code(
            answer: Result<Response<WaitForStateTransitionResultResponse>, DapiError>,
        ) -> u32 {
            let response = answer.expect("expected the wait to answer");
            let Some(ResponseVersion::V0(v0)) = response.into_inner().version else {
                panic!("expected a v0 response");
            };
            match v0.result {
                Some(WaitResult::Error(error)) => error.code,
                other => panic!("expected an execution error, got {other:?}"),
            }
        }

        #[tokio::test]
        async fn should_answer_with_an_event_that_came_before_the_wait_and_before_the_index() {
            // Tenderdash sent the event before it indexed the block, so the first lookup misses
            // a transaction whose event does not come again
            let tenderdash = LookupTenderdash::answering_in_turn(vec![
                Lookup::Missing,
                Lookup::Found(failed_transaction()),
            ])
            .await;
            let service = tenderdash.service(WAIT_TIMEOUT);
            let hash = [8u8; 32];
            service
                .websocket_client
                .publish_for_test(failed_transaction_event(hash, 7));

            let answer = service
                .wait_for_state_transition_result_impl(Request::new(unflagged_wait(hash)))
                .await;

            assert_eq!(execution_error_code(answer), 1);
            assert_eq!(tenderdash.lookups(), 0);
        }

        #[tokio::test]
        async fn should_look_up_a_transaction_whose_event_came_before_a_newer_block() {
            let tenderdash =
                LookupTenderdash::answering_in_turn(vec![Lookup::Found(failed_transaction())])
                    .await;
            let service = tenderdash.service(WAIT_TIMEOUT);
            let hash = [9u8; 32];
            // The event of a later block is sent only once the block before it is indexed
            for event in [
                failed_transaction_event(hash, 7),
                failed_transaction_event([10; 32], 8),
            ] {
                service.websocket_client.publish_for_test(event);
            }

            let answer = service
                .wait_for_state_transition_result_impl(Request::new(unflagged_wait(hash)))
                .await;

            assert_eq!(execution_error_code(answer), 1);
            assert_eq!(tenderdash.lookups(), 1);
        }

        #[tokio::test]
        async fn should_look_up_a_transaction_in_no_block_yet_only_once() {
            let tenderdash = LookupTenderdash::start(Duration::ZERO).await;
            let service = tenderdash.service(Duration::from_secs(30));
            let hash = [11u8; 32];
            // The newest block holds another transaction
            service
                .websocket_client
                .publish_for_test(failed_transaction_event([12; 32], 7));

            // The event comes after the time a repeated lookup would take to come
            let deliver_event = async {
                tenderdash.await_first_lookup().await;
                tokio::time::sleep(2 * TX_LOOKUP_RETRY_DELAY).await;
                service
                    .subscriber_manager
                    .notify(StreamingEvent::PlatformTx {
                        event: failed_transaction_event(hash, 8),
                    })
                    .await;
            };
            let (answer, ()) = tokio::join!(
                service.wait_for_state_transition_result_impl(Request::new(unflagged_wait(hash))),
                deliver_event
            );

            assert_eq!(execution_error_code(answer), 1);
            assert_eq!(tenderdash.lookups(), 1);
        }

        #[tokio::test]
        async fn should_time_out_while_the_lookup_keeps_failing_and_no_event_comes() {
            let tenderdash = LookupTenderdash::answering_in_turn(vec![Lookup::Failed]).await;
            // The second lookup comes after one of the delay, the third after three of it
            let service = tenderdash.service(2 * TX_LOOKUP_RETRY_DELAY);

            let answer = service
                .wait_for_state_transition_result_impl(Request::new(unflagged_wait([13; 32])))
                .await;

            assert!(
                matches!(answer, Err(DapiError::Timeout(_))),
                "expected the event timeout, got {answer:?}"
            );
            assert_eq!(tenderdash.lookups(), 2);
        }

        #[tokio::test]
        async fn should_answer_with_a_transaction_a_repeated_lookup_finds_after_a_failed_one() {
            // The transaction is in a block already, so no event comes for it, and Tenderdash
            // fails the first lookup of it
            let tenderdash = LookupTenderdash::answering_in_turn(vec![
                Lookup::Failed,
                Lookup::Found(failed_transaction()),
            ])
            .await;
            let service = tenderdash.service(Duration::from_secs(30));

            let answer = service
                .wait_for_state_transition_result_impl(Request::new(unflagged_wait([5; 32])))
                .await;

            // Without the second lookup the wait would end with its timeout
            assert_eq!(execution_error_code(answer), 1);
            assert_eq!(tenderdash.lookups(), 2);
        }

        #[tokio::test]
        async fn should_look_the_transaction_up_again_once_its_event_may_have_got_lost() {
            let tenderdash = LookupTenderdash::answering_in_turn(vec![
                Lookup::Missing,
                Lookup::Missing,
                Lookup::Found(failed_transaction()),
            ])
            .await;
            let service = Arc::new(tenderdash.service(Duration::from_secs(30)));
            let waiting = tokio::spawn({
                let service = Arc::clone(&service);
                async move {
                    service
                        .wait_for_state_transition_result_impl(Request::new(unflagged_wait(
                            [5; 32],
                        )))
                        .await
                }
            });
            // Without a gap the first answer of the index is the last lookup
            tenderdash.await_first_lookup().await;
            tokio::time::sleep(3 * TX_LOOKUP_RETRY_DELAY).await;
            assert_eq!(tenderdash.lookups(), 1);

            service.websocket_client.lose_events_for_test();

            let answer = waiting.await.expect("the wait does not panic");
            assert_eq!(execution_error_code(answer), 1);
            assert_eq!(tenderdash.lookups(), 3);
        }

        #[tokio::test]
        async fn should_stop_repeating_the_lookup_once_tenderdash_says_it_holds_no_such_hash() {
            let tenderdash =
                LookupTenderdash::answering_in_turn(vec![Lookup::Failed, Lookup::Missing]).await;
            // The third lookup would come after three of the first delay, half of this wait
            let wait_timeout = 6 * TX_LOOKUP_RETRY_DELAY;
            let service = tenderdash.service(wait_timeout);

            let answer = service
                .wait_for_state_transition_result_impl(Request::new(unflagged_wait([6; 32])))
                .await;

            // The second lookup said the transaction is in no block yet, so only its event can
            // end the wait from then on: a third lookup would have come within the wait
            assert!(
                matches!(answer, Err(DapiError::Timeout(_))),
                "expected the event timeout, got {answer:?}"
            );
            assert_eq!(tenderdash.lookups(), 2);
        }

        #[tokio::test]
        async fn should_still_answer_with_the_event_while_the_lookup_keeps_failing() {
            let tenderdash = LookupTenderdash::answering_in_turn(vec![Lookup::Failed]).await;
            let service = tenderdash.service(Duration::from_secs(30));
            let hash = [7u8; 32];

            // The event comes once Tenderdash has received the repeated lookup. A wait that
            // never repeats it fails the test here, instead of leaving it to wait for good
            let deliver_event = async {
                tokio::time::timeout(Duration::from_secs(10), async {
                    while tenderdash.lookups() < 2 {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                })
                .await
                .expect("expected Tenderdash to receive a second transaction lookup");
                service
                    .subscriber_manager
                    .notify(StreamingEvent::PlatformTx {
                        event: TransactionEvent {
                            hash: hex::encode_upper(hash),
                            height: 5,
                            result: TransactionResult::Success,
                            tx: TransactionBytes::Missing,
                        },
                    })
                    .await;
            };
            let (answer, ()) = tokio::join!(
                service.wait_for_state_transition_result_impl(Request::new(unflagged_wait(hash))),
                deliver_event
            );

            answer.expect("expected the event to end the wait");
        }
    }

    mod deadline {
        use super::super::optional_work_deadline;
        use std::time::Duration;
        use tokio::time::Instant;

        #[test]
        fn should_end_optional_work_by_the_wait_deadline_without_an_earlier_ingress_deadline() {
            let wait_deadline = Instant::now() + Duration::from_secs(30);

            assert_eq!(optional_work_deadline(wait_deadline, None), wait_deadline);
            assert_eq!(
                optional_work_deadline(wait_deadline, Some(wait_deadline + Duration::from_secs(1))),
                wait_deadline
            );
        }

        #[test]
        fn should_end_optional_work_by_the_ingress_deadline_when_it_comes_first() {
            let wait_deadline = Instant::now() + Duration::from_secs(30);
            let ingress = wait_deadline - Duration::from_secs(25);

            assert_eq!(
                optional_work_deadline(wait_deadline, Some(ingress)),
                ingress
            );
        }
    }

    mod execution_proof {
        use super::super::execution_proof_around_block;
        use dapi_grpc::drive::v0::GetStateTransitionExecutionProofResponse;
        use dapi_grpc::drive::v0::get_state_transition_execution_proof_response::StateAtBlock;
        use dapi_grpc::platform::v0::{Proof, ResponseMetadata};

        fn state_at(height: u64) -> StateAtBlock {
            StateAtBlock {
                proof: Some(Proof {
                    grovedb_proof: vec![height as u8],
                    ..Default::default()
                }),
                metadata: Some(ResponseMetadata {
                    height,
                    ..Default::default()
                }),
            }
        }

        fn pair(before: u64, after: u64) -> GetStateTransitionExecutionProofResponse {
            GetStateTransitionExecutionProofResponse {
                before: Some(state_at(before)),
                after: Some(state_at(after)),
            }
        }

        #[test]
        fn should_use_the_pair_around_the_block_that_executed_the_transition() {
            let (before, after) =
                execution_proof_around_block(pair(9, 10), 10).expect("expected the pair");

            assert_eq!(before.0.grovedb_proof, vec![9]);
            assert_eq!(before.1.height, 9);
            assert_eq!(after.0.grovedb_proof, vec![10]);
            assert_eq!(after.1.height, 10);
        }

        #[test]
        fn should_use_no_pair_when_drive_has_none() {
            assert!(
                execution_proof_around_block(
                    GetStateTransitionExecutionProofResponse::default(),
                    10
                )
                .is_none()
            );
        }

        #[test]
        fn should_use_no_pair_that_misses_a_side_or_a_part_of_one() {
            let mut no_before = pair(9, 10);
            no_before.before = None;
            let mut no_after = pair(9, 10);
            no_after.after = None;
            let mut no_proof = pair(9, 10);
            no_proof.before.as_mut().unwrap().proof = None;
            let mut no_metadata = pair(9, 10);
            no_metadata.after.as_mut().unwrap().metadata = None;

            for response in [no_before, no_after, no_proof, no_metadata] {
                assert!(execution_proof_around_block(response, 10).is_none());
            }
        }

        #[test]
        fn should_use_no_pair_of_another_block() {
            // The pair is of block 10, the transition was executed in block 11
            assert!(execution_proof_around_block(pair(9, 10), 11).is_none());
            // The two sides are not of consecutive blocks
            assert!(execution_proof_around_block(pair(8, 10), 10).is_none());
        }
    }

    fn document_batch_bytes(owner_id: Identifier) -> Vec<u8> {
        let base = DocumentBaseTransition::V0(DocumentBaseTransitionV0 {
            id: Identifier::new([3u8; 32]),
            identity_contract_nonce: 1,
            document_type_name: "note".to_string(),
            data_contract_id: Identifier::new([4u8; 32]),
        });
        StateTransition::Batch(BatchTransition::V0(BatchTransitionV0 {
            owner_id,
            transitions: vec![DocumentTransition::Delete(DocumentDeleteTransition::V0(
                DocumentDeleteTransitionV0 { base },
            ))],
            ..Default::default()
        }))
        .serialize_to_bytes()
        .expect("a document batch serializes")
    }

    #[test]
    fn transition_owner_is_the_identity_whose_balance_is_reported() {
        let owner_id = Identifier::new([7u8; 32]);
        assert_eq!(
            transition_owner_id(&document_batch_bytes(owner_id), PlatformVersion::latest()),
            Some(owner_id)
        );
        let transfer = StateTransition::IdentityCreditTransfer(
            IdentityCreditTransferTransition::V0(IdentityCreditTransferTransitionV0::default()),
        )
        .serialize_to_bytes()
        .expect("a transfer serializes");
        assert_eq!(
            transition_owner_id(&transfer, PlatformVersion::latest()),
            Some(Identifier::default())
        );
    }

    #[test]
    fn undecodable_bytes_report_no_owner() {
        assert_eq!(
            transition_owner_id(&[0xff; 8], PlatformVersion::latest()),
            None
        );
        assert_eq!(transition_owner_id(&[], PlatformVersion::latest()), None);
    }

    #[test]
    fn state_transition_hash_must_be_exact_width() {
        assert!(validate_state_transition_hash(&[0; STATE_TRANSITION_HASH_SIZE]).is_ok());

        for length in [0, 1, 31, 33, 20 * 1024] {
            assert!(matches!(
                validate_state_transition_hash(&vec![0; length]),
                Err(DapiError::InvalidArgument(message)) if message.contains("must be 32 bytes")
            ));
        }
    }

    /// Extract the `StateTransitionBroadcastError` from a
    /// `WaitForStateTransitionResultResponse`, unwrapping the V0 / Error layers.
    fn extract_st_error(
        response: Response<WaitForStateTransitionResultResponse>,
    ) -> StateTransitionBroadcastError {
        let inner = response.into_inner();
        match inner.version {
            Some(
                dapi_grpc::platform::v0::wait_for_state_transition_result_response::Version::V0(
                    v0,
                ),
            ) => match v0.result {
                Some(
                    dapi_grpc::platform::v0::wait_for_state_transition_result_response::wait_for_state_transition_result_response_v0::Result::Error(
                        st_err,
                    ),
                ) => st_err,
                other => panic!("expected Error result, got {:?}", other),
            },
            other => panic!("expected V0, got {:?}", other),
        }
    }

    #[test]
    fn build_error_response_from_tenderdash_client_error() {
        let tenderdash_status = TenderdashStatus::new(42, Some("td error".to_string()), None);
        let error = DapiError::TenderdashClientError(tenderdash_status);
        let response =
            build_wait_for_state_transition_error_response(&error, WaitResponseVersion::V0);
        let st_err = extract_st_error(response);
        assert_eq!(st_err.code, 42);
        assert_eq!(st_err.message, "td error");
    }

    #[test]
    fn build_error_response_from_generic_dapi_error() {
        let error = DapiError::Timeout("timed out".to_string());
        let response =
            build_wait_for_state_transition_error_response(&error, WaitResponseVersion::V0);
        let st_err = extract_st_error(response);
        // DapiError::Timeout -> to_status() -> Code::Internal (13)
        assert_eq!(st_err.code, dapi_grpc::tonic::Code::Internal as u32);
        assert!(
            st_err.message.contains("timed out"),
            "expected message to contain 'timed out', got: {}",
            st_err.message
        );
    }

    #[test]
    fn build_error_response_from_error_with_empty_status_message() {
        // Internal error with a message should produce non-empty message
        let error = DapiError::Internal("internal failure".to_string());
        let response =
            build_wait_for_state_transition_error_response(&error, WaitResponseVersion::V0);
        let st_err = extract_st_error(response);
        assert!(st_err.message.contains("internal failure"));
    }
}
