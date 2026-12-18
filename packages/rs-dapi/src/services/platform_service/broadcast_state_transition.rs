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
use crate::services::platform_service::error_mapping::decode_abci_error_info;
use crate::services::platform_service::error_mapping::map_tenderdash_message;
use crate::services::platform_service::shielded_proof_failure_budget::{
    INVALID_SHIELDED_PROOF_CODE, SourceKey, bundle_action_limit, orchard_action_count,
};
use base64::prelude::*;
use dapi_grpc::platform::v0::get_status_request::{self, GetStatusRequestV0};
use dapi_grpc::platform::v0::get_status_response;
use dapi_grpc::platform::v0::{
    BroadcastStateTransitionRequest, BroadcastStateTransitionResponse, GetStatusRequest,
    GetStatusResponse,
};
use dpp::state_transition;
use dpp::version::{PLATFORM_VERSIONS, PlatformVersion};
use sha2::{Digest, Sha256};
use std::time::Duration;
use tonic::Request;
use tonic::metadata::MetadataValue;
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

        validate_state_transition_not_empty(&tx)?;
        // Bytes no known version admits are refused without waiting for the
        // status lookup.
        validate_state_transition_bytes_size(&tx, MOST_PERMISSIVE_SIZE_VERSION)?;
        // While every known version has the same limits, the active one
        // cannot change either check, so a broadcast does not wait for it.
        let active_version = if KNOWN_LIMITS_ARE_UNIFORM {
            None
        } else {
            self.active_version().await
        };
        validate_state_transition_bytes_size(
            &tx,
            active_version.unwrap_or(MOST_PERMISSIVE_SIZE_VERSION),
        )?;

        let txid = Sha256::digest(&tx).to_vec();
        let txid_hex = hex::encode(&txid);

        let reservation = match source {
            Some(source) => self
                .shielded_proof_failure_budget
                .try_reserve(
                    source,
                    orchard_action_count(&tx, bundle_action_limit(active_version)),
                )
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
        match self.tenderdash_client.tx(txid_base64.clone()).await {
            Ok(tx_response) => {
                if !tx_response.tx_result.is_empty() || !tx_response.tx.is_empty() {
                    return Err(DapiError::AlreadyExists(
                        "state transition already in chain".to_string(),
                    ));
                }
            }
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

/// How long a broadcast waits for Drive's status before it falls back to the
/// largest limits this build knows.
const ACTIVE_VERSION_LOOKUP_TIMEOUT: Duration = Duration::from_secs(2);

impl PlatformServiceImpl {
    /// The protocol version the network runs now, from the cached
    /// `getStatus`. `None` when the status does not answer in
    /// [`ACTIVE_VERSION_LOOKUP_TIMEOUT`] or names a version this build does
    /// not know; callers then fall back to the largest limit any version
    /// compiled into this build has. Among those versions, DAPI then never
    /// refuses what the network could accept, nor charges less proof work
    /// than Drive does; a newer version this build does not know may raise
    /// either limit past that fallback until DAPI is upgraded. Drive enforces
    /// the active version's limits when it decodes.
    async fn active_version(&self) -> Option<&'static PlatformVersion> {
        let request = Request::new(GetStatusRequest {
            version: Some(get_status_request::Version::V0(GetStatusRequestV0 {})),
        });
        let status = match tokio::time::timeout(
            ACTIVE_VERSION_LOOKUP_TIMEOUT,
            self.get_status_impl(request),
        )
        .await
        {
            Ok(Ok(response)) => Some(response.into_inner()),
            Ok(Err(error)) => {
                debug!(%error, "Status unavailable; falling back to the largest known limits");
                None
            }
            Err(_) => {
                debug!("Status timed out; falling back to the largest known limits");
                None
            }
        };
        active_platform_version(status.as_ref())
    }
}

/// The protocol version Drive reports as current in `status`, when this
/// build knows it.
fn active_platform_version(status: Option<&GetStatusResponse>) -> Option<&'static PlatformVersion> {
    let get_status_response::Version::V0(status) = status?.version.as_ref()?;
    let current = status
        .version
        .as_ref()?
        .protocol
        .as_ref()?
        .drive
        .as_ref()?
        .current;
    PlatformVersion::get(current).ok()
}

/// Whether every known protocol version has the same state transition size
/// and shielded action limits.
const KNOWN_LIMITS_ARE_UNIFORM: bool = limits_are_uniform(PLATFORM_VERSIONS);

const fn limits_are_uniform(versions: &[PlatformVersion]) -> bool {
    let mut index = 1;
    while index < versions.len() {
        let first = &versions[0].system_limits;
        let other = &versions[index].system_limits;
        if other.max_state_transition_size != first.max_state_transition_size
            || other.max_contract_state_transition_size != first.max_contract_state_transition_size
            || other.max_shielded_transition_actions != first.max_shielded_transition_actions
        {
            return false;
        }
        index += 1;
    }
    true
}

/// Fallback for unavailable status. Both limits must cover every earlier version.
const MOST_PERMISSIVE_SIZE_VERSION: &PlatformVersion =
    &PLATFORM_VERSIONS[most_permissive_size_index(PLATFORM_VERSIONS)];

const fn largest_limit(version: &PlatformVersion) -> u64 {
    let limits = &version.system_limits;
    if limits.max_contract_state_transition_size > limits.max_state_transition_size {
        limits.max_contract_state_transition_size
    } else {
        limits.max_state_transition_size
    }
}

const fn most_permissive_size_index(versions: &[PlatformVersion]) -> usize {
    let mut most_permissive = 0;
    let mut index = 1;
    while index < versions.len() {
        if largest_limit(&versions[index]) > largest_limit(&versions[most_permissive]) {
            most_permissive = index;
        }
        index += 1;
    }
    most_permissive
}

fn validate_state_transition_not_empty(tx: &[u8]) -> Result<(), DapiError> {
    if tx.is_empty() {
        debug!("State transition is empty");
        return Err(DapiError::InvalidArgument(
            "State Transition is not specified".to_string(),
        ));
    }

    Ok(())
}

fn validate_state_transition_bytes_size(
    tx: &[u8],
    platform_version: &PlatformVersion,
) -> Result<(), DapiError> {
    if let Err(e) = state_transition::validate_state_transition_bytes_size(tx, platform_version) {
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
    let mut status = tonic::Status::resource_exhausted(
        "too many rejected shielded state transitions from this address; retry later",
    );
    let seconds = retry_after.as_secs() + u64::from(retry_after.subsec_nanos() > 0);
    status
        .metadata_mut()
        .insert("ratelimit-reset", MetadataValue::from(seconds));
    DapiError::Status(status)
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

    let abci_info = info.map(decode_abci_error_info).unwrap_or_default();
    let message = if error_message.is_empty() {
        None
    } else {
        Some(error_message.to_string())
    };
    DapiError::TenderdashClientError(TenderdashStatus::with_item_index(
        i64::from(code),
        message,
        abci_info.consensus_error,
        abci_info.item_index,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_pick_the_version_with_the_largest_size_limit() {
        let with_limit = |limit| {
            let mut version = PlatformVersion::latest().clone();
            version.system_limits.max_state_transition_size = limit;
            version.system_limits.max_contract_state_transition_size = limit;
            version
        };

        assert_eq!(most_permissive_size_index(&[with_limit(100)]), 0);
        assert_eq!(
            most_permissive_size_index(&[with_limit(100), with_limit(300), with_limit(200)]),
            1
        );
        assert_eq!(
            most_permissive_size_index(&[with_limit(300), with_limit(100), with_limit(300)]),
            0
        );
    }

    #[test]
    fn should_check_the_size_against_the_given_version_limit() {
        let mut version = PlatformVersion::latest().clone();
        version.system_limits.max_state_transition_size = 100;

        assert!(validate_state_transition_bytes_size(&[2; 100], &version).is_ok());
        assert!(matches!(
            validate_state_transition_bytes_size(&[2; 101], &version),
            Err(DapiError::InvalidArgument(message)) if message.contains("maximum size of 100 bytes")
        ));
    }

    #[test]
    fn should_check_the_contract_limit_at_the_active_version_or_fall_back_on_missing_status() {
        let old = status_with_current_version(15);
        let current = status_with_current_version(16);
        for (status, admits) in [(Some(&old), false), (Some(&current), true), (None, true)] {
            let version = active_platform_version(status).unwrap_or(MOST_PERMISSIVE_SIZE_VERSION);
            for tag in [0, 1, 2] {
                let tx = vec![tag; 100_000];
                assert_eq!(
                    validate_state_transition_bytes_size(&tx, version).is_ok(),
                    admits && tag < 2
                );
            }
        }
        for version in PLATFORM_VERSIONS {
            for tag in [0, 2] {
                assert!(
                    state_transition::state_transition_size_limit(&[tag], version)
                        <= state_transition::state_transition_size_limit(
                            &[tag],
                            MOST_PERMISSIVE_SIZE_VERSION
                        )
                );
            }
        }
    }

    #[test]
    fn should_compare_contract_limits_even_when_general_limits_match() {
        let first = PlatformVersion::latest().clone();
        let mut second = first.clone();
        second.system_limits.max_contract_state_transition_size += 1;
        let versions = [first, second];
        assert!(!limits_are_uniform(&versions));
        assert_eq!(most_permissive_size_index(&versions), 1);
    }

    #[test]
    fn should_see_whether_the_known_limits_differ() {
        let with_limits = |size, actions| {
            let mut version = PlatformVersion::latest().clone();
            version.system_limits.max_state_transition_size = size;
            version.system_limits.max_shielded_transition_actions = actions;
            version
        };

        assert!(limits_are_uniform(&[with_limits(100, 16)]));
        assert!(limits_are_uniform(&[
            with_limits(100, 16),
            with_limits(100, 16)
        ]));
        assert!(!limits_are_uniform(&[
            with_limits(100, 16),
            with_limits(200, 16)
        ]));
        assert!(!limits_are_uniform(&[
            with_limits(100, 16),
            with_limits(100, 32)
        ]));
    }

    #[test]
    fn should_refuse_an_empty_state_transition() {
        assert!(validate_state_transition_not_empty(&[1]).is_ok());
        assert!(matches!(
            validate_state_transition_not_empty(&[]),
            Err(DapiError::InvalidArgument(message)) if message.contains("not specified")
        ));
    }

    fn status_with_current_version(current: u32) -> GetStatusResponse {
        use get_status_response::GetStatusResponseV0;
        use get_status_response::get_status_response_v0::{
            Version, version::Protocol, version::protocol::Drive,
        };

        GetStatusResponse {
            version: Some(get_status_response::Version::V0(GetStatusResponseV0 {
                version: Some(Version {
                    protocol: Some(Protocol {
                        drive: Some(Drive {
                            current,
                            ..Default::default()
                        }),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            })),
        }
    }

    #[test]
    fn should_take_the_current_drive_version_from_the_status() {
        let first = PLATFORM_VERSIONS[0].protocol_version;
        let status = status_with_current_version(first);

        assert_eq!(
            active_platform_version(Some(&status)).map(|version| version.protocol_version),
            Some(first)
        );
    }

    #[test]
    fn should_have_no_active_version_without_a_known_current_version() {
        assert!(active_platform_version(None).is_none());
        assert!(active_platform_version(Some(&GetStatusResponse::default())).is_none());
        assert!(active_platform_version(Some(&status_with_current_version(0))).is_none());
        assert!(active_platform_version(Some(&status_with_current_version(u32::MAX))).is_none());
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

    #[tokio::test]
    async fn should_carry_the_item_index_of_a_check_tx_refusal_through_broadcast() {
        use crate::clients::TenderdashClient;
        use crate::services::platform_service::error_mapping::{
            ABCI_RESPONSE_INFO_ITEM_INDEX_KEY, GRPC_METADATA_BATCH_ITEM_INDEX_KEY,
        };
        use axum::{Json, Router, routing::post};
        use dpp::consensus::ConsensusError;
        use dpp::platform_value::platform_value;
        use dpp::serialization::PlatformSerializableWithPlatformVersion;
        use serde::Deserialize;
        use serde_json::{Value, json};
        use std::sync::{Arc, Mutex};
        use tokio::net::TcpListener;

        let consensus_error = ConsensusError::DefaultError;
        let consensus_error_bytes = consensus_error
            .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
            .expect("serialize consensus error");

        let info_with_index = {
            let cbor = platform_value!({
                "data": {
                    "serializedError": consensus_error_bytes.clone(),
                    ABCI_RESPONSE_INFO_ITEM_INDEX_KEY: 2u32,
                }
            })
            .to_cbor_buffer()
            .expect("encode cbor");
            BASE64_STANDARD.encode(cbor)
        };
        let info_without_index = {
            let cbor = platform_value!({
                "data": {
                    "serializedError": consensus_error_bytes.clone(),
                }
            })
            .to_cbor_buffer()
            .expect("encode cbor");
            BASE64_STANDARD.encode(cbor)
        };

        let reply: Arc<Mutex<Value>> = Arc::new(Mutex::new(json!({})));
        let reply_ref = Arc::clone(&reply);
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind test tenderdash");
        let addr = listener.local_addr().expect("local addr");
        let router = Router::new().route(
            "/",
            post(move |Json(call): Json<Value>| {
                let reply_ref = Arc::clone(&reply_ref);
                async move {
                    let mut body = reply_ref.lock().unwrap().clone();
                    body["id"] = call["id"].clone();
                    Json(body)
                }
            }),
        );
        let server = tokio::spawn(async move {
            axum::serve(listener, router).await.expect("serve");
        });

        let mut service = PlatformServiceImpl::without_backends();
        service.tenderdash_client = Arc::new(TenderdashClient::with_test_base_url(format!(
            "http://{addr}"
        )));

        #[derive(Deserialize)]
        struct DriveErrorDataBin {
            code: i64,
            item_index: Option<u32>,
        }

        // 1. Immediate CheckTx refusal carrying `itemIndex`: propagates
        // `item_index` in gRPC metadata and `drive-error-data-bin` while
        // preserving the exact serialized `ConsensusError` bytes untouched.
        *reply.lock().unwrap() = json!({
            "jsonrpc": "2.0",
            "result": {
                "code": 10001,
                "data": "item refused at check_tx",
                "info": info_with_index,
                "hash": "00"
            }
        });
        let err = service
            .broadcast_state_transition_impl(Request::new(BroadcastStateTransitionRequest {
                state_transition: vec![2u8; 32],
            }))
            .await
            .expect_err("expected immediate CheckTx refusal");
        let status = err.to_status();
        assert_eq!(status.code(), tonic::Code::InvalidArgument);
        assert_eq!(
            status
                .metadata()
                .get(GRPC_METADATA_BATCH_ITEM_INDEX_KEY)
                .and_then(|v| v.to_str().ok()),
            Some("2")
        );
        assert_eq!(
            status
                .metadata()
                .get_bin("dash-serialized-consensus-error-bin")
                .expect("consensus error metadata")
                .to_bytes()
                .expect("consensus error bytes")
                .as_ref(),
            consensus_error_bytes.as_slice()
        );
        let drive_error_bytes = status
            .metadata()
            .get_bin("drive-error-data-bin")
            .expect("drive error data metadata")
            .to_bytes()
            .expect("drive error bytes");
        let parsed: DriveErrorDataBin =
            ciborium::de::from_reader(drive_error_bytes.as_ref()).expect("parse cbor");
        assert_eq!(parsed.code, 10001);
        assert_eq!(parsed.item_index, Some(2));

        // 2. Batch-level CheckTx refusal (without `itemIndex`): no
        // `dash-batch-item-index` header, consensus error bytes still intact.
        *reply.lock().unwrap() = json!({
            "jsonrpc": "2.0",
            "result": {
                "code": 10001,
                "data": "batch refused at check_tx",
                "info": info_without_index,
                "hash": "00"
            }
        });
        let err = service
            .broadcast_state_transition_impl(Request::new(BroadcastStateTransitionRequest {
                state_transition: vec![2u8; 32],
            }))
            .await
            .expect_err("expected batch-level CheckTx refusal");
        let status = err.to_status();
        assert!(
            status
                .metadata()
                .get(GRPC_METADATA_BATCH_ITEM_INDEX_KEY)
                .is_none()
        );
        assert_eq!(
            status
                .metadata()
                .get_bin("dash-serialized-consensus-error-bin")
                .expect("consensus error metadata")
                .to_bytes()
                .expect("consensus error bytes")
                .as_ref(),
            consensus_error_bytes.as_slice()
        );

        // 3. `WitnessesForbidden` (-32008) RPC error preserves its distinct
        // code and reason without injecting item_index or consensus error bytes.
        *reply.lock().unwrap() = json!({
            "jsonrpc": "2.0",
            "error": {
                "code": -32008,
                "message": "WitnessesForbidden",
                "data": "witnesses are forbidden while block.max_witness_bytes is 0"
            }
        });
        let err = service
            .broadcast_state_transition_impl(Request::new(BroadcastStateTransitionRequest {
                state_transition: vec![2u8; 32],
            }))
            .await
            .expect_err("expected WitnessesForbidden refusal");
        let status = err.to_status();
        assert_eq!(
            status.metadata().get("code").and_then(|v| v.to_str().ok()),
            Some("-32008")
        );
        assert_eq!(status.message(), "WitnessesForbidden");
        assert!(
            status
                .metadata()
                .get(GRPC_METADATA_BATCH_ITEM_INDEX_KEY)
                .is_none()
        );
        assert!(
            status
                .metadata()
                .get_bin("dash-serialized-consensus-error-bin")
                .is_none()
        );

        server.abort();
    }
}
