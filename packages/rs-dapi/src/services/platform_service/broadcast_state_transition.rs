/*!
 * Complex implementation of broadcastStateTransition
 *
 * This module implements the full logic for broadcasting state transitions
 * to the Tenderdash network, including validation, error handling, and
 * duplicate detection, following the JavaScript DAPI implementation.
 */

use crate::error::DapiError;
use crate::services::PlatformServiceImpl;
use crate::services::platform_service::TenderdashStatus;
use crate::services::platform_service::error_mapping::{
    TX_ALREADY_COMMITTED, decode_consensus_error, map_tenderdash_message,
    resource_exhausted_with_reset,
};
use crate::services::platform_service::shielded_proof_failure_budget::{
    INVALID_SHIELDED_PROOF_CODE, SourceKey, orchard_action_count,
};
use base64::prelude::*;
use dapi_grpc::platform::v0::{BroadcastStateTransitionRequest, BroadcastStateTransitionResponse};
use dpp::state_transition::validate_state_transition_size;
use dpp::version::PlatformVersion;
use sha2::{Digest, Sha256};
use std::time::Duration;
use tonic::Request;
use tracing::{Instrument, debug, trace};

impl PlatformServiceImpl {
    /// Complex implementation of broadcastStateTransition
    ///
    /// This method:
    /// 1. Validates the state transition request
    /// 2. Refuses a source that spent its shielded proof failure budget
    /// 3. Converts the state transition to base64 for Tenderdash
    /// 4. Broadcasts via Tenderdash RPC
    /// 5. Handles complex error scenarios including duplicates
    /// 6. Charges the source's budget when Drive finds the proof invalid
    /// 7. Returns appropriate gRPC responses
    ///
    /// ## Returned Values
    ///
    /// code: non-zero on error
    /// data: string error message or null
    /// info: base64-encoded CBOR with error details or null
    /// hash: base64-encoded hash of the state transition or null
    pub async fn broadcast_state_transition_impl(
        &self,
        request: Request<BroadcastStateTransitionRequest>,
    ) -> Result<BroadcastStateTransitionResponse, DapiError> {
        let source = SourceKey::of_request(&request);
        let BroadcastStateTransitionRequest {
            state_transition: tx,
        } = request.into_inner();

        validate_state_transition_bytes(&tx)?;

        let txid = Sha256::digest(&tx).to_vec();
        let txid_hex = hex::encode(&txid);

        let reservation = match source {
            Some(source) => self
                .shielded_proof_failure_budget
                .try_reserve(source, orchard_action_count(&tx))
                .map_err(|retry_after| {
                    debug!(
                        ?source,
                        ?retry_after,
                        tx = %txid_hex,
                        "broadcast_state_transition: source spent its shielded proof failure budget"
                    );
                    proof_failure_budget_refusal(retry_after)
                })?,
            None => None,
        };

        let result = self.broadcast_to_tenderdash(&tx, &txid, &txid_hex).await;

        if let Some(reservation) = reservation {
            if matches!(
                &result,
                Err(DapiError::TenderdashClientError(status))
                    if status.code == INVALID_SHIELDED_PROOF_CODE
            ) {
                reservation.charge();
            } else {
                reservation.refund();
            }
        }

        result
    }

    /// Broadcast validated state transition bytes and classify Tenderdash's answer.
    async fn broadcast_to_tenderdash(
        &self,
        tx: &[u8],
        txid: &[u8],
        txid_hex: &str,
    ) -> Result<BroadcastStateTransitionResponse, DapiError> {
        let span = tracing::trace_span!("broadcast_state_transition_impl", tx = %txid_hex);

        async move {
            // Convert to base64 for Tenderdash RPC
            let tx_base64 = BASE64_STANDARD.encode(tx);

            // Attempt to broadcast the transaction; note that both Ok and Err can contain
            // information about the broadcast result, so we need to handle both.
            let error_result = match self.tenderdash_client.broadcast_tx(tx_base64.clone()).await {
                Ok(broadcast_result) => {
                    if broadcast_result.code == 0 {
                        trace!(
                            st_hash = %txid_hex,
                            "broadcast_state_transition: state transition broadcasted successfully"
                        );
                        // we are good, no need to return anything specific
                        return Ok(BroadcastStateTransitionResponse {});
                    } else {
                        debug!(
                            code = broadcast_result.code,
                            info = ?broadcast_result.info,
                            data = ?broadcast_result.data,
                            tx = %txid_hex,
                            "broadcast_state_transition: State transition broadcast failed - service error"
                        );

                        // Prefer detailed error message if provided in `data`, otherwise fallback to `info`.
                        let error_message = if broadcast_result.data.is_empty() {
                            broadcast_result.info.clone()
                        } else {
                            broadcast_result.data.clone()
                        };

                        let info = if broadcast_result.info.is_empty() {
                            None
                        } else {
                            Some(broadcast_result.info.as_str())
                        };

                        map_broadcast_error(broadcast_result.code, &error_message, info)
                    }
                }
                Err(DapiError::TenderdashClientError(e)) => DapiError::TenderdashClientError(e),
                Err(error) => {
                    tracing::debug!(
                        error = %error,
                        tx = %txid_hex,
                        "broadcast_state_transition: Error broadcasting state transition to Tenderdash"
                    );
                    return Err(error);
                }
            };

            let response: Result<BroadcastStateTransitionResponse, DapiError> = match error_result {
                DapiError::AlreadyExists(_) => self.handle_duplicate_transaction(tx, txid).await,
                e => Err(e),
            };

            response.inspect_err(|e| {
                debug!(
                    error = %e,
                    st_hash = %txid_hex,
                    "broadcast_state_transition: failed to broadcast state transition to Tenderdash"
                );
            })
        }
        .instrument(span)
        .await
    }

    /// Handle duplicate transaction scenarios
    async fn handle_duplicate_transaction(
        &self,
        st_bytes: &[u8],
        txid: &[u8],
    ) -> Result<BroadcastStateTransitionResponse, DapiError> {
        let txid_base64 = BASE64_STANDARD.encode(txid);

        debug!(tx = txid_base64, "Checking duplicate state transition",);

        // Check if the ST is in the mempool
        match self.tenderdash_client.unconfirmed_tx(&txid_base64).await {
            Ok(_) => {
                return Err(DapiError::AlreadyExists(
                    "state transition already in mempool".to_string(),
                ));
            }
            Err(DapiError::TenderdashClientError(status)) => {
                let is_not_found = status
                    .message
                    .as_deref()
                    .map(|message| message.contains("not found"))
                    .unwrap_or(false);

                if !is_not_found {
                    return Err(DapiError::TenderdashClientError(status));
                }
            }
            Err(DapiError::NotFound(_)) => {}
            Err(e) => return Err(e),
        }

        // Check if the ST is already committed to the blockchain
        match self.tenderdash_client.tx_for_duplicate(&txid_base64).await {
            Ok(tx) if !tx.tx_result.is_empty() || !tx.tx.is_empty() => {
                let message = "state transition already in chain".to_owned();
                let Some(height) = tx.committed_height() else {
                    return Err(DapiError::AlreadyExists(message));
                };
                let mut status = TenderdashStatus::new(TX_ALREADY_COMMITTED, Some(message), None);
                status.committed_height = Some(height);
                status.data = Some(Box::new(height.to_string().into()));
                return Err(DapiError::TenderdashClientError(status));
            }
            Ok(_) => {}
            Err(DapiError::NotFound(e)) => {
                tracing::trace!(
                    error = %e,
                    "State transition not found in chain, will re-validate with CheckTx"
                );
            }
            Err(e) => return Err(e),
        }

        // If not in mempool and not in chain, re-validate with CheckTx
        let st_base64 = BASE64_STANDARD.encode(st_bytes);
        match self.tenderdash_client.check_tx(st_base64).await {
            Ok(check_response) => {
                if check_response.code != 0 {
                    let val = serde_json::to_value(check_response)?;
                    return Err(DapiError::from_tenderdash_error(val));
                }

                // CheckTx passes but ST was removed from block - this is a bug
                debug!(
                    tx_bytes = hex::encode(st_bytes),
                    "State transition is passing CheckTx but removed from the block by proposer; potential bug, please report",
                );

                Err(DapiError::Internal("State Transition processing error. Please report faulty state transition and try to create a new state transition with different hash as a workaround.".to_string()))
            }
            Err(DapiError::Client(message)) => {
                if message.contains("ECONNRESET") || message.contains("socket hang up") {
                    Err(DapiError::Unavailable(
                        "Tenderdash is not available".to_string(),
                    ))
                } else {
                    Err(DapiError::Internal(format!(
                        "Failed checking state transition: {}",
                        message
                    )))
                }
            }
            Err(DapiError::TenderdashClientError(rpc_error)) => {
                Err(DapiError::TenderdashClientError(rpc_error))
            }
            Err(other) => Err(DapiError::Internal(format!(
                "State transition check failed: {}",
                other
            ))),
        }
    }
}

fn validate_state_transition_bytes(tx: &[u8]) -> Result<(), DapiError> {
    if tx.is_empty() {
        debug!("State transition is empty");
        return Err(DapiError::InvalidArgument(
            "State Transition is not specified".to_string(),
        ));
    }

    // `latest()` is a static upper bound, not the network's active version:
    // every released version so far shares the same limit, and if a future
    // version raises it, latest ≥ active keeps this a pure pre-filter —
    // Drive still enforces the active version's limit authoritatively.
    if let Err(e) = validate_state_transition_size(tx.len() as u64, PlatformVersion::latest()) {
        let max_size = e.max_size_bytes();
        debug!(actual = tx.len(), max_size, "State transition is too large");
        return Err(DapiError::InvalidArgument(format!(
            "State Transition exceeds maximum size of {max_size} bytes"
        )));
    }

    Ok(())
}

/// Refuse a source that spent its shielded proof failure budget. The
/// `ratelimit-reset` header is the one Envoy's rate limiter sends, so the
/// SDK stops sending to this node for that long and tries another one.
fn proof_failure_budget_refusal(retry_after: Duration) -> DapiError {
    let seconds = retry_after
        .as_secs()
        .saturating_add(u64::from(retry_after.subsec_nanos() > 0));
    resource_exhausted_with_reset(
        "too many rejected shielded state transitions from this address; retry later",
        seconds,
    )
}

/// Convert Tenderdash broadcast error details into a structured `DapiError`.
fn map_broadcast_error(code: u32, error_message: &str, info: Option<&str>) -> DapiError {
    // TODO: prefer code over message when possible
    tracing::trace!(
        "broadcast_state_transition: Classifying broadcast error {}: {}",
        code,
        error_message
    );

    if let Some(mapped_error) = map_tenderdash_message(error_message) {
        return mapped_error;
    }

    let consensus_error = info.and_then(|x| decode_consensus_error(x.to_string()));
    let message = if error_message.is_empty() {
        None
    } else {
        Some(error_message.to_string())
    };
    DapiError::TenderdashClientError(TenderdashStatus::new(
        i64::from(code),
        message,
        consensus_error,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::State;
    use axum::routing::post;
    use axum::{Json, Router};
    use dapi_grpc::platform::v0::platform_server::Platform;
    use dpp::platform_value::{BinaryData, Identifier};
    use dpp::serialization::PlatformSerializable;
    use dpp::shielded::SerializedAction;
    use dpp::state_transition::StateTransition;
    use dpp::state_transition::shield_from_identity_transition::ShieldFromIdentityTransition;
    use dpp::state_transition::shield_from_identity_transition::v0::ShieldFromIdentityTransitionV0;
    use serde_json::{Value, json};
    use std::collections::VecDeque;
    use std::net::Ipv4Addr;
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;
    use tonic::metadata::MetadataValue;

    #[test]
    fn state_transition_size_is_checked_before_broadcast_work() {
        let max_size = PlatformVersion::latest()
            .system_limits
            .max_state_transition_size as usize;

        assert!(validate_state_transition_bytes(&vec![1; max_size]).is_ok());
        assert!(matches!(
            validate_state_transition_bytes(&vec![1; max_size + 1]),
            Err(DapiError::InvalidArgument(message)) if message.contains("maximum size")
        ));
        assert!(matches!(
            validate_state_transition_bytes(&[]),
            Err(DapiError::InvalidArgument(message)) if message.contains("not specified")
        ));
    }

    #[test]
    fn should_refuse_a_spent_budget_as_a_rate_limit_with_whole_seconds() {
        let status = proof_failure_budget_refusal(Duration::from_millis(2_500)).to_status();

        assert_eq!(status.code(), tonic::Code::ResourceExhausted);
        assert_eq!(
            status
                .metadata()
                .get("ratelimit-reset")
                .and_then(|value| value.to_str().ok()),
            Some("3")
        );
    }

    struct StubTenderdashState {
        methods_seen: Mutex<Vec<String>>,
        replies: Mutex<VecDeque<Value>>,
    }

    struct StubTenderdash {
        url: String,
        state: Arc<StubTenderdashState>,
        server: JoinHandle<()>,
    }

    impl Drop for StubTenderdash {
        fn drop(&mut self) {
            self.server.abort();
        }
    }

    impl StubTenderdash {
        async fn start(replies: Vec<Value>) -> Self {
            let state = Arc::new(StubTenderdashState {
                methods_seen: Mutex::new(Vec::new()),
                replies: Mutex::new(replies.into()),
            });
            let app =
                Router::new()
                    .route(
                        "/",
                        post(
                            |State(state): State<Arc<StubTenderdashState>>,
                             Json(body): Json<Value>| async move {
                                let id = body.get("id").cloned().unwrap_or(json!("1"));
                                let method = body
                                    .get("method")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_string();
                                state
                                    .methods_seen
                                    .lock()
                                    .expect("methods lock")
                                    .push(method);
                                let mut reply = state
                                    .replies
                                    .lock()
                                    .expect("replies lock")
                                    .pop_front()
                                    .expect("scripted Tenderdash reply");
                                reply["id"] = id;
                                Json(reply)
                            },
                        ),
                    )
                    .with_state(Arc::clone(&state));
            let listener = TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind stub Tenderdash listener");
            let addr = listener.local_addr().expect("stub Tenderdash local addr");
            let server = tokio::spawn(async move {
                let _ = axum::serve(listener, app).await;
            });
            Self {
                url: format!("http://{addr}"),
                state,
                server,
            }
        }

        fn methods_seen(&self) -> Vec<String> {
            self.state
                .methods_seen
                .lock()
                .expect("methods lock")
                .clone()
        }
    }

    fn action_bearing_shield_from_identity_bytes() -> Vec<u8> {
        let action = SerializedAction {
            nullifier: [1; 32],
            rk: [2; 32],
            cmx: [3; 32],
            encrypted_note: vec![4; 16],
            cv_net: [5; 32],
            spend_auth_sig: [6; 64],
        };
        let transition = StateTransition::ShieldFromIdentity(ShieldFromIdentityTransition::V0(
            ShieldFromIdentityTransitionV0 {
                identity_id: Identifier::from([7; 32]),
                amount: 1_000,
                actions: vec![action.clone(), action],
                anchor: [8; 32],
                proof: vec![9; 64],
                binding_signature: [10; 64],
                nonce: 1,
                user_fee_increase: 0,
                signature_public_key_id: 1,
                signature: BinaryData::new(vec![11; 65]),
            },
        ));
        let bytes = transition
            .serialize_to_bytes()
            .expect("serialize ShieldFromIdentity transition");
        assert_eq!(orchard_action_count(&bytes), 2);
        bytes
    }

    fn broadcast_request_from_source(
        tx: Vec<u8>,
        forwarded_ip: &str,
    ) -> Request<BroadcastStateTransitionRequest> {
        let mut request = Request::new(BroadcastStateTransitionRequest {
            state_transition: tx,
        });
        request.metadata_mut().insert(
            "x-forwarded-for",
            MetadataValue::try_from(forwarded_ip).expect("valid x-forwarded-for"),
        );
        request
    }

    #[tokio::test]
    async fn should_return_committed_transaction_without_duplicate_lookup_and_refund_budget() {
        let stub = StubTenderdash::start(vec![json!({
            "jsonrpc": "2.0",
            "error": {"code": -32006, "message": "Tx already committed", "data": "12345"}
        })])
        .await;
        let service = PlatformServiceImpl::with_test_tenderdash(&stub.url);
        let status = service
            .broadcast_state_transition(broadcast_request_from_source(
                action_bearing_shield_from_identity_bytes(),
                "203.0.113.10",
            ))
            .await
            .expect_err("committed duplicate returns a status");

        assert_eq!(stub.methods_seen(), vec!["broadcast_tx_sync"]);
        let source = SourceKey::V4(Ipv4Addr::new(203, 0, 113, 10));
        assert_eq!(
            service.shielded_proof_failure_budget.source_debt(source),
            Duration::ZERO
        );
        assert_eq!(status.code(), tonic::Code::AlreadyExists);
        assert_eq!(status.metadata().get("code").unwrap(), "-32006");
        assert_eq!(
            status.metadata().get("dash-committed-height").unwrap(),
            "12345"
        );
    }

    #[tokio::test]
    async fn should_refund_the_proof_failure_budget_for_admission_refusals() {
        let replies = vec![
            json!({
                "jsonrpc": "2.0",
                "error": {
                    "code": -32010,
                    "message": "Tx from the same sender already exists in mempool",
                    "data": "tx from the same sender already exists in mempool: sender \"id:1\", pending tx DEADBEEF"
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "error": {
                    "code": -32002,
                    "message": "Mempool is full",
                    "data": "mempool is full: number of txs 100 (max: 100), total txs bytes 5000 (max: 5000)"
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "error": {
                    "code": -32603,
                    "message": "Internal error",
                    "data": "rpc error: code = ResourceExhausted desc = check tx admission for this identity nonce is cooling down; retry_after_secs=42"
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "error": {
                    "code": -32603,
                    "message": "Internal error",
                    "data": "rpc error: code = ResourceExhausted desc = check tx verification capacity is temporarily unavailable"
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "result": {
                    "code": INVALID_SHIELDED_PROOF_CODE,
                    "data": "invalid shielded proof",
                    "info": ""
                }
            }),
        ];

        let stub = StubTenderdash::start(replies).await;
        let service = PlatformServiceImpl::with_test_tenderdash(&stub.url);
        let tx = action_bearing_shield_from_identity_bytes();
        let source = SourceKey::V4(Ipv4Addr::new(203, 0, 113, 10));

        for _ in 0..4 {
            let _ = service
                .broadcast_state_transition_impl(broadcast_request_from_source(
                    tx.clone(),
                    "203.0.113.10",
                ))
                .await
                .expect_err("admission refusal returns error");
            assert_eq!(
                service.shielded_proof_failure_budget.source_debt(source),
                Duration::ZERO,
                "admission refusals must refund the proof failure budget"
            );
        }

        let _ = service
            .broadcast_state_transition_impl(broadcast_request_from_source(tx, "203.0.113.10"))
            .await
            .expect_err("40902 returns error");
        assert!(
            service.shielded_proof_failure_budget.source_debt(source) > Duration::ZERO,
            "40902 invalid shielded proof must still charge the proof failure budget"
        );
    }

    #[tokio::test]
    async fn should_answer_admission_refusals_through_the_real_rpc_parser() {
        let tx = action_bearing_shield_from_identity_bytes();

        // 1. Direct broadcast_tx_sync JSON-RPC error objects, including verifying
        //    that -32010 never triggers unconfirmed_tx, tx, or check_tx.
        let direct_cases = [
            (
                json!({
                    "jsonrpc": "2.0",
                    "error": {
                        "code": -32010,
                        "message": "Tx from the same sender already exists in mempool",
                        "data": "tx from the same sender already exists in mempool: sender \"id:1\", pending tx DEADBEEF"
                    }
                }),
                tonic::Code::FailedPrecondition,
                None,
                "already pending on this node",
            ),
            (
                json!({
                    "jsonrpc": "2.0",
                    "error": {
                        "code": -32002,
                        "message": "Mempool is full",
                        "data": "mempool is full: number of txs 100 (max: 100), total txs bytes 5000 (max: 5000)"
                    }
                }),
                tonic::Code::ResourceExhausted,
                Some("5"),
                "mempool is full",
            ),
            (
                json!({
                    "jsonrpc": "2.0",
                    "error": {
                        "code": -32603,
                        "message": "Internal error",
                        "data": "rpc error: code = ResourceExhausted desc = check tx admission for this identity nonce is cooling down; retry_after_secs=42"
                    }
                }),
                tonic::Code::FailedPrecondition,
                None,
                "retry after 42 seconds",
            ),
            (
                json!({
                    "jsonrpc": "2.0",
                    "error": {
                        "code": -32603,
                        "message": "Internal error",
                        "data": "rpc error: code = ResourceExhausted desc = check tx verification capacity is temporarily unavailable"
                    }
                }),
                tonic::Code::ResourceExhausted,
                Some("1"),
                "temporarily unavailable; retry",
            ),
        ];

        for (reply, expected_code, expected_reset, expected_substr) in direct_cases {
            let stub = StubTenderdash::start(vec![reply]).await;
            let service = PlatformServiceImpl::with_test_tenderdash(&stub.url);
            let status = service
                .broadcast_state_transition(Request::new(BroadcastStateTransitionRequest {
                    state_transition: tx.clone(),
                }))
                .await
                .expect_err("broadcast_state_transition must return mapped status");

            assert_eq!(status.code(), expected_code);
            assert!(
                status.message().contains(expected_substr),
                "expected {:?} in {:?}",
                expected_substr,
                status.message()
            );
            assert_eq!(
                status
                    .metadata()
                    .get("ratelimit-reset")
                    .and_then(|value| value.to_str().ok()),
                expected_reset
            );
            assert!(status.metadata().get("code").is_none());
            assert_eq!(stub.methods_seen(), vec!["broadcast_tx_sync"]);
        }

        // 2. Synthetic duplicate fallback path: broadcast_tx_sync returns an Ok
        //    result that maps to AlreadyExists, unconfirmed_tx misses, tx returns
        //    a synthetic empty result, and check_tx answers Drive busy or cooldown.
        let fallback_cases = [
            (
                "rpc error: code = ResourceExhausted desc = check tx verification capacity is temporarily unavailable",
                tonic::Code::ResourceExhausted,
                Some("1"),
                "temporarily unavailable; retry",
            ),
            (
                "rpc error: code = ResourceExhausted desc = check tx admission for this identity nonce is cooling down; retry_after_secs=19",
                tonic::Code::FailedPrecondition,
                None,
                "retry after 19 seconds",
            ),
        ];

        for (check_tx_data, expected_code, expected_reset, expected_substr) in fallback_cases {
            let stub = StubTenderdash::start(vec![
                json!({
                    "jsonrpc": "2.0",
                    "result": {
                        "code": 1,
                        "data": "tx already exists in cache",
                        "info": ""
                    }
                }),
                json!({
                    "jsonrpc": "2.0",
                    "error": {
                        "code": -32603,
                        "message": "Internal error",
                        "data": "tx not found"
                    }
                }),
                json!({
                    "jsonrpc": "2.0",
                    "result": {}
                }),
                json!({
                    "jsonrpc": "2.0",
                    "error": {
                        "code": -32603,
                        "message": "Internal error",
                        "data": check_tx_data
                    }
                }),
            ])
            .await;
            let service = PlatformServiceImpl::with_test_tenderdash(&stub.url);
            let status = service
                .broadcast_state_transition(Request::new(BroadcastStateTransitionRequest {
                    state_transition: tx.clone(),
                }))
                .await
                .expect_err("duplicate fallback check_tx refusal must return mapped status");

            assert_eq!(status.code(), expected_code);
            assert_ne!(status.code(), tonic::Code::Internal);
            assert!(
                status.message().contains(expected_substr),
                "expected {:?} in {:?}",
                expected_substr,
                status.message()
            );
            assert_eq!(
                status
                    .metadata()
                    .get("ratelimit-reset")
                    .and_then(|value| value.to_str().ok()),
                expected_reset
            );
            assert_eq!(
                stub.methods_seen(),
                vec!["broadcast_tx_sync", "unconfirmed_tx", "tx", "check_tx"]
            );
        }
    }

    async fn indexed_duplicate_status(result: serde_json::Value) -> tonic::Status {
        let stub = StubTenderdash::start(vec![
            json!({
                "jsonrpc": "2.0",
                "result": {
                    "code": 1,
                    "data": "tx already exists in cache",
                    "info": ""
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "error": {
                    "code": -32603,
                    "message": "Internal error",
                    "data": "tx not found"
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "result": result
            }),
        ])
        .await;
        let service = PlatformServiceImpl::with_test_tenderdash(&stub.url);
        let status = service
            .broadcast_state_transition(broadcast_request_from_source(vec![1], "203.0.113.11"))
            .await
            .expect_err("indexed duplicate returns AlreadyExists status");
        assert_eq!(
            stub.methods_seen(),
            vec!["broadcast_tx_sync", "unconfirmed_tx", "tx"]
        );
        assert_eq!(status.code(), tonic::Code::AlreadyExists);
        status
    }

    #[tokio::test]
    async fn should_report_indexed_duplicate_with_positive_commit_height() {
        for (result, height) in [
            (json!({"tx": "AQ==", "height": "12345"}), 12345u64),
            (json!({"tx_result": {"code": 1}, "height": 1}), 1u64),
            (
                json!({"tx": "AQ==", "height": u64::MAX.to_string()}),
                u64::MAX,
            ),
        ] {
            let status = indexed_duplicate_status(result).await;
            assert_eq!(status.message(), "state transition already in chain");
            assert_eq!(status.metadata().get("code").unwrap(), "-32006");
            assert_eq!(
                status
                    .metadata()
                    .get("dash-committed-height")
                    .unwrap()
                    .to_str()
                    .unwrap(),
                height.to_string()
            );
            let bytes = status
                .metadata()
                .get_bin("drive-error-data-bin")
                .unwrap()
                .to_bytes()
                .unwrap();
            let details: serde_json::Value = ciborium::from_reader(bytes.as_ref()).unwrap();
            assert_eq!(details["code"], -32006);
            assert_eq!(details["message"], "state transition already in chain");
            assert_eq!(details["committed_height"], height);
            assert_eq!(details["data"], height.to_string());
        }
    }

    #[tokio::test]
    async fn should_report_indexed_duplicate_without_usable_commit_height() {
        for result in [
            json!({"tx": "AQ=="}),
            json!({"tx": "AQ==", "height": 0}),
            json!({"tx": "AQ==", "height": "-1"}),
            json!({"tx": "AQ==", "height": "unknown"}),
            json!({"tx": "AQ==", "height": null}),
            json!({"tx": "AQ==", "height": "18446744073709551616"}),
        ] {
            let status = indexed_duplicate_status(result).await;
            assert_eq!(status.message(), "state transition already in chain");
            assert!(status.metadata().get("code").is_none());
            assert!(status.metadata().get("dash-committed-height").is_none());
            assert!(status.metadata().get_bin("drive-error-data-bin").is_none());
        }
    }
}
