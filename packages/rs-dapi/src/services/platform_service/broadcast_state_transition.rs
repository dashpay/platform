/*!
 * Complex implementation of broadcastStateTransition
 *
 * This module implements the full logic for broadcasting state transitions
 * to the Tenderdash network, including validation, error handling, and
 * duplicate detection, following the JavaScript DAPI implementation.
 */

use crate::clients::tenderdash_client::{
    is_missing_from_index, is_missing_from_mempool, method_error,
};
use crate::error::DapiError;
use crate::services::PlatformServiceImpl;
use crate::services::platform_service::TenderdashStatus;
use crate::services::platform_service::error_mapping::{
    map_tenderdash_message, resource_exhausted_with_reset,
};
use crate::services::platform_service::shielded_proof_failure_budget::{
    INVALID_SHIELDED_PROOF_CODE, SourceKey, bundle_action_limit, orchard_action_count,
};
use base64::prelude::*;
use dapi_grpc::platform::TenderdashErrorCode;
use dapi_grpc::platform::v0::get_status_request::{self, GetStatusRequestV0};
use dapi_grpc::platform::v0::get_status_response;
use dapi_grpc::platform::v0::{
    BroadcastStateTransitionRequest, BroadcastStateTransitionResponse, GetStatusRequest,
    GetStatusResponse,
};
use dpp::state_transition::split_form::validate_broadcast_size;
use dpp::version::{PLATFORM_VERSIONS, PlatformVersion};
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
            witness,
            state_transition: tx,
        } = request.into_inner();

        validate_state_transition_not_empty(&tx)?;
        // Bytes no known version admits are refused without waiting for the
        // status lookup.
        validate_state_transition_bytes_size(&tx, &witness, MOST_PERMISSIVE_SIZE_VERSION)?;
        // While every known version has the same limits, the active one
        // cannot change either check, so a broadcast does not wait for it.
        let active_version = if KNOWN_LIMITS_ARE_UNIFORM {
            None
        } else {
            self.active_version().await
        };
        let version = active_version.unwrap_or(MOST_PERMISSIVE_SIZE_VERSION);
        validate_state_transition_bytes_size(&tx, &witness, version)?;

        let txid = Sha256::digest(&tx).to_vec();
        let txid_hex = hex::encode(&txid);

        let reservation = match source {
            Some(source) => self
                .shielded_proof_failure_budget
                .try_reserve(
                    source,
                    orchard_action_count(&tx, bundle_action_limit(active_version), version),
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

        let result = self
            .broadcast_to_tenderdash(&tx, &witness, &txid, &txid_hex)
            .await;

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
        witness: &[u8],
        txid: &[u8],
        txid_hex: &str,
    ) -> Result<BroadcastStateTransitionResponse, DapiError> {
        let span = tracing::trace_span!("broadcast_state_transition_impl", tx = %txid_hex);

        async move {
            // Convert to base64 for Tenderdash RPC
            let tx_base64 = BASE64_STANDARD.encode(tx);
            let witness_base64 = (!witness.is_empty()).then(|| BASE64_STANDARD.encode(witness));

            // Attempt to broadcast the transaction; note that both Ok and Err can contain
            // information about the broadcast result, so we need to handle both.
            let error_result = match self.tenderdash_client
                .broadcast_tx(&tx_base64, witness_base64.as_deref())
                .await
            {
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

                        map_broadcast_error(
                            broadcast_result.code,
                            &broadcast_result.data,
                            &broadcast_result.info,
                        )
                    }
                }
                // A JSON-RPC cache hit has no stored refusal. Return its code
                // directly. Only the legacy ABCI message needs a second CheckTx.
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
                DapiError::AlreadyExists(_) => self
                    .handle_duplicate_transaction(&tx_base64, witness_base64.as_deref(), txid)
                    .await,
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
        tx_base64: &str,
        witness_base64: Option<&str>,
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
            Err(error)
                if is_missing_from_mempool(&error)
                    || method_error(&error) == Some("tx not found") => {}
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
                let mut status = TenderdashStatus::new(
                    TenderdashErrorCode::TxAlreadyCommitted as i64,
                    Some(message),
                    None,
                );
                status.committed_height = Some(height);
                status.data = Some(Box::new(height.to_string().into()));
                return Err(DapiError::TenderdashClientError(status));
            }
            Ok(_) => {}
            Err(error) if is_missing_from_index(&error) => {}
            Err(DapiError::NotFound(e)) => {
                tracing::trace!(
                    error = %e,
                    "State transition not found in chain, will re-validate with CheckTx"
                );
            }
            Err(e) => return Err(e),
        }

        // If not in mempool and not in chain, re-validate with CheckTx
        match self
            .tenderdash_client
            .check_tx(tx_base64, witness_base64)
            .await
        {
            Ok(check_response) => {
                if check_response.code != 0 {
                    let val = serde_json::to_value(check_response)?;
                    return Err(DapiError::from_tenderdash_error(val));
                }

                // CheckTx passes but ST was removed from block - this is a bug
                debug!(
                    tx = txid_base64,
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
            || smart_contract_limit(&versions[index]) != smart_contract_limit(&versions[0])
            || other.max_shielded_transition_actions != first.max_shielded_transition_actions
        {
            return false;
        }
        index += 1;
    }
    true
}

/// Fallback for unavailable status. Its limits must cover those of every version. Of versions
/// with the same largest limit it is the last one, as only that knows the later kinds of
/// transitions.
const MOST_PERMISSIVE_SIZE_VERSION: &PlatformVersion =
    &PLATFORM_VERSIONS[most_permissive_size_index(PLATFORM_VERSIONS)];

/// The limit of transitions about the code of a contract.
const fn smart_contract_limit(version: &PlatformVersion) -> u64 {
    let limits = &version.system_limits;
    match &limits.smart_contracts {
        Some(limits) => limits.max_state_transition_size,
        None => limits.max_state_transition_size,
    }
}

const fn largest_limit(version: &PlatformVersion) -> u64 {
    let limits = &version.system_limits;
    let mut largest = limits.max_state_transition_size;
    if limits.max_contract_state_transition_size > largest {
        largest = limits.max_contract_state_transition_size;
    }
    if smart_contract_limit(version) > largest {
        largest = smart_contract_limit(version);
    }
    largest
}

const fn most_permissive_size_index(versions: &[PlatformVersion]) -> usize {
    let mut most_permissive = 0;
    let mut index = 1;
    while index < versions.len() {
        if largest_limit(&versions[index]) >= largest_limit(&versions[most_permissive]) {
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
    witness: &[u8],
    platform_version: &PlatformVersion,
) -> Result<(), DapiError> {
    if let Err(e) = validate_broadcast_size(tx, witness, platform_version) {
        let max_size = e.max_size_bytes();
        debug!(
            actual = tx.len() + witness.len(),
            max_size, "State transition is too large"
        );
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
fn map_broadcast_error(code: u32, data: &str, info: &str) -> DapiError {
    // ABCI result codes are separate from the negative JSON-RPC error codes.
    tracing::trace!(
        "broadcast_state_transition: Classifying broadcast error {}: {}",
        code,
        data
    );

    if let Some(mapped_error) = map_tenderdash_message(if data.is_empty() { info } else { data }) {
        return mapped_error;
    }

    let mut status = TenderdashStatus::from_abci_result(code, data, info);
    // Without a message or a consensus error, `info` goes out as Drive encoded it: clients tell a
    // failed CheckTx by that.
    if status.message.is_none() && !info.is_empty() {
        status.message = Some(info.to_owned());
    }
    DapiError::TenderdashClientError(status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::platform_service::error_mapping::{MAX_ERROR_HEADERS_SIZE, headers_size};
    use axum::extract::State;
    use axum::routing::post;
    use axum::{Json, Router};
    use dapi_grpc::platform::v0::platform_client::PlatformClient;
    use dapi_grpc::platform::v0::platform_server::{Platform, PlatformServer};
    use dpp::consensus::ConsensusError;
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::basic::json_schema_error::JsonSchemaError;
    use dpp::consensus::basic::value_error::ValueError;
    use dpp::consensus::codes::ErrorWithCode;
    use dpp::platform_value::{BinaryData, Identifier, platform_value};
    use dpp::serialization::{
        PlatformDeserializableUntrusted, PlatformSerializable,
        PlatformSerializableWithPlatformVersion,
    };
    use dpp::shielded::SerializedAction;
    use dpp::state_transition::shield_from_identity_transition::ShieldFromIdentityTransition;
    use dpp::state_transition::shield_from_identity_transition::v0::ShieldFromIdentityTransitionV0;
    use dpp::state_transition::split_form::RawStateTransition;
    use dpp::state_transition::{self, SMART_CONTRACT_TRANSITION_TAG, StateTransition};
    use platform_version::version::mocks::v8_test::TEST_PLATFORM_V8;
    use rs_dapi_client::transport::{TransportError, TransportRequest};
    use serde_json::{Value, json};
    use std::collections::VecDeque;
    use std::net::Ipv4Addr;
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;
    use tonic::Code;
    use tonic::metadata::MetadataValue;

    #[test]
    fn should_pick_the_version_with_the_largest_size_limit() {
        let with_limit = |limit| {
            let mut version = PlatformVersion::latest().clone();
            version.system_limits.max_state_transition_size = limit;
            version.system_limits.max_contract_state_transition_size = limit;
            version.system_limits.smart_contracts = None;
            version
        };

        assert_eq!(most_permissive_size_index(&[with_limit(100)]), 0);
        assert_eq!(
            most_permissive_size_index(&[with_limit(100), with_limit(300), with_limit(200)]),
            1
        );
        assert_eq!(
            most_permissive_size_index(&[with_limit(300), with_limit(100), with_limit(300)]),
            2
        );
    }

    #[test]
    fn should_check_the_size_against_the_given_version_limit() {
        let mut version = PlatformVersion::latest().clone();
        version.system_limits.max_state_transition_size = 100;

        assert!(validate_state_transition_bytes_size(&[2; 100], &[], &version).is_ok());
        assert!(matches!(
            validate_state_transition_bytes_size(&[2; 101], &[], &version),
            Err(DapiError::InvalidArgument(message)) if message.contains("maximum size of 100 bytes")
        ));
    }

    #[test]
    fn should_check_the_contract_limit_at_the_active_version_or_fall_back_on_missing_status() {
        let [older, old, current] = [15, 16, 17].map(status_with_current_version);
        for (status, admitted) in [
            (Some(&older), &[][..]),
            (Some(&old), &[0, 1]),
            (Some(&current), &[0, 1, SMART_CONTRACT_TRANSITION_TAG]),
            (None, &[0, 1, SMART_CONTRACT_TRANSITION_TAG]),
        ] {
            let version = active_platform_version(status).unwrap_or(MOST_PERMISSIVE_SIZE_VERSION);
            for tag in [0, 1, 2, SMART_CONTRACT_TRANSITION_TAG] {
                let tx = vec![tag; 100_000];
                assert_eq!(
                    validate_state_transition_bytes_size(&tx, &[], version).is_ok(),
                    admitted.contains(&tag)
                );
            }
        }
        for version in PLATFORM_VERSIONS {
            for tag in 0..=u8::MAX {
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
        let mut without_code = with_limits(100, 16);
        without_code.system_limits.smart_contracts = None;
        assert!(!limits_are_uniform(&[without_code, with_limits(100, 16)]));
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
                witness: Vec::new(),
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
                witness: Vec::new(),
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
                witness: Vec::new(),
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

    struct StubTenderdashState {
        methods_seen: Mutex<Vec<String>>,
        params: Mutex<Vec<Value>>,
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
                params: Mutex::new(Vec::new()),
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
                                // Answer the status/net_info calls active_version() makes before an
                                // uncached broadcast without consuming scripted replies.
                                if matches!(method.as_str(), "status" | "net_info") {
                                    return Json(json!({
                                        "jsonrpc": "2.0",
                                        "id": id,
                                        "error": {
                                            "code": -32601,
                                            "message": "status unavailable in test"
                                        }
                                    }));
                                }
                                state
                                    .methods_seen
                                    .lock()
                                    .expect("methods lock")
                                    .push(method);
                                state.params.lock().unwrap().push(body["params"].clone());
                                let mut reply = state
                                    .replies
                                    .lock()
                                    .expect("replies lock")
                                    .pop_front()
                                    .expect("scripted Tenderdash reply");
                                reply["jsonrpc"] = json!("2.0");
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

    fn action_bearing_shield_from_identity() -> StateTransition {
        let action = SerializedAction {
            nullifier: [1; 32],
            rk: [2; 32],
            cmx: [3; 32],
            encrypted_note: vec![4; 16],
            cv_net: [5; 32],
            spend_auth_sig: [6; 64],
        };
        StateTransition::ShieldFromIdentity(ShieldFromIdentityTransition::V0(
            ShieldFromIdentityTransitionV0 {
                identity_id: Identifier::from([7; 32]),
                amount: 1_000,
                actions: vec![action.clone(), action],
                anchor: [8; 32],
                proof: vec![9; 7_264], // Two-action Orchard proof.
                binding_signature: [10; 64],
                nonce: 1,
                user_fee_increase: 0,
                signature_public_key_id: 1,
                signature: BinaryData::new(vec![11; 65]),
            },
        ))
    }

    fn action_bearing_shield_from_identity_bytes() -> Vec<u8> {
        let bytes = action_bearing_shield_from_identity()
            .serialize_to_bytes()
            .expect("serialize ShieldFromIdentity transition");
        assert_eq!(
            orchard_action_count(&bytes, bundle_action_limit(None), PlatformVersion::latest()),
            2
        );
        bytes
    }

    fn broadcast_request_from_source(
        tx: Vec<u8>,
        forwarded_ip: &str,
    ) -> Request<BroadcastStateTransitionRequest> {
        let mut request = Request::new(BroadcastStateTransitionRequest {
            witness: Vec::new(),
            state_transition: tx,
        });
        request.metadata_mut().insert(
            "x-forwarded-for",
            MetadataValue::try_from(forwarded_ip).expect("valid x-forwarded-for"),
        );
        request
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
                    witness: Vec::new(),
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
            assert!(status.metadata().get_bin("drive-error-data-bin").is_none());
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
                    witness: Vec::new(),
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
            let params = stub.state.params.lock().unwrap();
            assert_eq!(params[0], json!({"tx":BASE64_STANDARD.encode(&tx)}));
            assert_eq!(params[3], params[0]);
        }
    }

    #[test]
    fn should_apply_combined_wire_limit_to_split_transitions() {
        let pair = RawStateTransition::split(
            &action_bearing_shield_from_identity(),
            None,
            &TEST_PLATFORM_V8,
        )
        .unwrap();
        let witness = pair.witness.unwrap();
        let mut version = PlatformVersion::latest().clone();
        version.system_limits.max_state_transition_size =
            (pair.transaction.len() + witness.len()) as u64;
        assert!(
            validate_state_transition_bytes_size(&pair.transaction, &witness, &version).is_ok()
        );
        version.system_limits.max_state_transition_size -= 1;
        assert!(matches!(
            validate_state_transition_bytes_size(&pair.transaction, &witness, &version),
            Err(DapiError::InvalidArgument(_))
        ));
    }

    async fn indexed_duplicate_status(result: Value) -> tonic::Status {
        let stub = StubTenderdash::start(vec![
            json!({"result":{"code":1,"data":"tx already exists in cache"}}),
            json!({"error":{"code":-32603,"message":"transaction ABCD not found"}}),
            json!({"result":result}),
        ])
        .await;
        let service = PlatformServiceImpl::with_test_tenderdash(&stub.url);
        let status = service
            .broadcast_state_transition(broadcast_request_from_source(vec![1], "203.0.113.11"))
            .await
            .unwrap_err();
        assert_eq!(
            stub.methods_seen(),
            ["broadcast_tx_sync", "unconfirmed_tx", "tx"]
        );
        assert_eq!(status.code(), Code::AlreadyExists);
        status
    }

    #[tokio::test]
    async fn should_report_indexed_duplicate_with_positive_commit_height() {
        for (result, height) in [
            (json!({"tx":"AQ==","height":"12345"}), 12345),
            (json!({"tx_result":{"code":1},"height":1}), 1),
            (json!({"tx":"AQ==","height":u64::MAX.to_string()}), u64::MAX),
        ] {
            let status = indexed_duplicate_status(result).await;
            assert_eq!(status.metadata().get("code").unwrap(), "-32006");
            let bytes = status
                .metadata()
                .get_bin("drive-error-data-bin")
                .unwrap()
                .to_bytes()
                .unwrap();
            let details: Value = ciborium::from_reader(bytes.as_ref()).unwrap();
            assert_eq!(details["committed_height"], height);
            assert_eq!(details["data"], height.to_string());
            assert_eq!(
                TransportError::Grpc(status).committed_height(),
                Some(height)
            );
        }
    }

    #[tokio::test]
    async fn should_report_indexed_duplicate_without_usable_commit_height() {
        for result in [
            json!({"tx":"AQ=="}),
            json!({"tx":"AQ==","height":0}),
            json!({"tx":"AQ==","height":"-1"}),
            json!({"tx":"AQ==","height":"unknown"}),
            json!({"tx":"AQ==","height":null}),
            json!({"tx":"AQ==","height":"18446744073709551616"}),
        ] {
            let status = indexed_duplicate_status(result).await;
            assert_eq!(status.message(), "state transition already in chain");
            assert!(status.metadata().get("code").is_none());
            assert!(status.metadata().get("dash-committed-height").is_none());
            assert!(status.metadata().get_bin("drive-error-data-bin").is_none());
        }
    }

    #[tokio::test]
    async fn should_charge_split_proof_work_and_forward_both_fields_on_legacy_duplicate() {
        let stub = StubTenderdash::start(vec![
            json!({"result":{"code":1,"data":"tx already exists in cache"}}),
            json!({"error":{"code":-32603,"message":"transaction ABCD not found"}}),
            json!({"error":{"code":-32603,"message":"tx (ABCD) not found, err: %!w(<nil>)"}}),
            json!({"result":{"code":INVALID_SHIELDED_PROOF_CODE,"data":"invalid proof"}}),
        ])
        .await;
        let service = PlatformServiceImpl::with_test_tenderdash(&stub.url);
        let pair = RawStateTransition::split(
            &action_bearing_shield_from_identity(),
            None,
            &TEST_PLATFORM_V8,
        )
        .unwrap();
        let expected = json!({
            "tx": BASE64_STANDARD.encode(&pair.transaction),
            "witness": BASE64_STANDARD.encode(pair.witness.as_ref().unwrap())
        });
        let hash = BASE64_STANDARD.encode(pair.id());
        assert_eq!(
            orchard_action_count(
                &pair.transaction,
                bundle_action_limit(None),
                PlatformVersion::latest()
            ),
            2
        );
        let mut request = broadcast_request_from_source(pair.transaction, "203.0.113.10");
        request.get_mut().witness = pair.witness.unwrap();
        let status = service
            .broadcast_state_transition(request)
            .await
            .unwrap_err();
        assert_eq!(status.metadata().get("code").unwrap(), "40902");
        let params = stub.state.params.lock().unwrap();
        assert_eq!(params[0], expected);
        assert_eq!(params[1]["hash"], hash);
        assert_eq!(params[3], expected);
        assert!(
            service
                .shielded_proof_failure_budget
                .source_debt(SourceKey::V4(Ipv4Addr::new(203, 0, 113, 10)))
                > Duration::ZERO
        );
    }

    #[tokio::test]
    async fn should_map_tenderdash_codes_before_message_and_preserve_data() {
        for (code, expected) in [
            (-32000, Code::AlreadyExists),
            (-32001, Code::InvalidArgument),
            (-32002, Code::ResourceExhausted),
            (-32003, Code::DeadlineExceeded),
            (-32004, Code::ResourceExhausted),
            (-32005, Code::DeadlineExceeded),
            (-32006, Code::AlreadyExists),
            (-32007, Code::InvalidArgument),
            (-32008, Code::FailedPrecondition),
            (-32009, Code::NotFound),
        ] {
            let stub = StubTenderdash::start(vec![json!({
                "error": {"code": code, "message": "Tx already exists in cache", "data": "12345"}
            })])
            .await;
            let service = PlatformServiceImpl::with_test_tenderdash(&stub.url);
            let status = service
                .broadcast_state_transition(broadcast_request_from_source(vec![1], "203.0.113.11"))
                .await
                .unwrap_err();
            assert_eq!(status.code(), expected);
            assert_eq!(stub.methods_seen(), ["broadcast_tx_sync"]);
            assert_eq!(stub.state.params.lock().unwrap()[0], json!({"tx":"AQ=="}));
            if code == -32002 {
                assert_eq!(status.metadata().get("ratelimit-reset").unwrap(), "5");
                assert!(status.metadata().get("code").is_none());
                assert!(status.metadata().get_bin("drive-error-data-bin").is_none());
                continue;
            }
            assert_eq!(
                status.metadata().get("code").unwrap().to_str().unwrap(),
                code.to_string()
            );
            let bytes = status
                .metadata()
                .get_bin("drive-error-data-bin")
                .unwrap()
                .to_bytes()
                .unwrap();
            let details: Value = ciborium::from_reader(bytes.as_ref()).unwrap();
            assert_eq!(details["message"], "Tx already exists in cache");
            assert_eq!(details["data"], "12345");
            assert_eq!(
                details["committed_height"].as_u64(),
                (code == -32006).then_some(12345)
            );
            let transport = TransportError::Grpc(status);
            assert_eq!(transport.tenderdash_code().unwrap() as i32, code);
            assert_eq!(
                transport.committed_height(),
                (code == -32006).then_some(12345)
            );
        }
    }

    /// The `info` Drive puts on a CheckTx response: base64 of the CBOR map holding its error.
    fn drive_error_info(message: &str) -> String {
        let cbor = platform_value!({ "message": message })
            .to_cbor_buffer()
            .expect("encode cbor");
        BASE64_STANDARD.encode(cbor)
    }

    /// The status a broadcast answers with, and whether the client takes the node to have
    /// possibly accepted the transition.
    async fn classified_broadcast(replies: Vec<Value>) -> (tonic::Status, bool) {
        let stub = StubTenderdash::start(replies).await;
        let service = PlatformServiceImpl::with_test_tenderdash(&stub.url);
        let status = service
            .broadcast_state_transition(broadcast_request_from_source(vec![1], "203.0.113.12"))
            .await
            .expect_err("the broadcast fails");
        assert!(
            stub.state.replies.lock().unwrap().is_empty(),
            "every scripted reply was asked for"
        );
        let possibly_accepted = BroadcastStateTransitionRequest::default()
            .classify_error(&TransportError::Grpc(status.clone()))
            .possibly_accepted;
        (status, possibly_accepted)
    }

    fn assert_internal_with_code(status: &tonic::Status, code: &str) {
        assert_eq!(status.code(), Code::Internal);
        assert_eq!(status.metadata().get("code").unwrap(), code);
    }

    #[tokio::test]
    async fn should_let_the_client_read_a_failed_check_tx() {
        let text = "storage: identity: critical balance overflow error";
        let (status, possibly_accepted) = classified_broadcast(vec![json!({
            "result": {"code": 13, "data": "", "info": drive_error_info(text)}
        })])
        .await;

        assert_internal_with_code(&status, "13");
        assert!(!possibly_accepted);
        assert_eq!(
            TransportError::Grpc(status)
                .check_tx_internal_error()
                .as_deref(),
            Some(text)
        );
    }

    /// After a cache hit an earlier copy may still be admitted, so the failed recheck must not
    /// reach the client in the shape of a refused delivery.
    #[tokio::test]
    async fn should_keep_a_failed_recheck_after_a_cache_hit_uncertain() {
        let text = "storage: identity: a unique key with that hash already exists";
        for (data, info) in [
            (String::new(), drive_error_info(text)),
            (drive_error_info(text), String::new()),
        ] {
            let (status, possibly_accepted) = classified_broadcast(vec![
                json!({"result": {"code": 1, "data": "tx already exists in cache"}}),
                json!({"error": {"code": -32603, "message": "transaction ABCD not found"}}),
                json!({"result": {}}),
                json!({"result": {"code": 13, "data": data, "info": info}}),
            ])
            .await;

            assert_internal_with_code(&status, "13");
            assert!(possibly_accepted, "{status:?}");
        }
    }

    #[tokio::test]
    async fn should_keep_a_json_rpc_error_uncertain() {
        let data = drive_error_info("storage: identity: a unique key already exists");
        for code in [-32603, 13] {
            let (status, possibly_accepted) = classified_broadcast(vec![json!({
                "error": {"code": code, "message": "Internal error", "data": data.clone()}
            })])
            .await;

            assert_internal_with_code(&status, &code.to_string());
            assert!(possibly_accepted, "{status:?}");
        }
    }

    /// The refusal of a document whose text breaks the `pattern` of its schema. Its summary
    /// quotes the whole text, as the schema check writes it.
    fn pattern_refusal(text_len: usize) -> ConsensusError {
        let text = "a".repeat(text_len - 1) + "C";
        JsonSchemaError::new(
            format!(r#""{text}" does not match "^[a-z]*$""#),
            "pattern".to_string(),
            "/label".to_string(),
            "/properties/label/pattern".to_string(),
            platform_value!({ "pattern": "^[a-z]*$" }),
            String::new(),
        )
        .into()
    }

    fn serialized(error: &ConsensusError) -> Vec<u8> {
        error
            .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
            .expect("serialize consensus error")
    }

    /// Tenderdash's answer to a transition that Drive refuses with `error` at CheckTx.
    fn refused_at_check_tx(error: &ConsensusError, item_index: Option<u32>) -> Value {
        let mut data = platform_value!({ "serializedError": serialized(error) });
        if let Some(index) = item_index {
            data.insert("itemIndex".to_string(), index.into())
                .expect("a map takes a key");
        }
        let info = platform_value!({ "data": data })
            .to_cbor_buffer()
            .expect("encode cbor");
        json!({"result": {
            "code": error.code(), "data": "", "info": BASE64_STANDARD.encode(info)
        }})
    }

    /// The consensus error a client decodes out of `status`, under the budget it decodes with.
    fn consensus_error_of(status: &tonic::Status) -> Option<ConsensusError> {
        let bytes = status
            .metadata()
            .get_bin("dash-serialized-consensus-error-bin")?
            .to_bytes()
            .expect("binary header");
        Some(ConsensusError::deserialize_from_bytes_untrusted(&bytes).expect("decodes"))
    }

    #[test_case::test_case(900, true)]
    #[test_case::test_case(1_700, true)]
    #[test_case::test_case(2_000, false)]
    #[test_case::test_case(50_000, false)]
    #[tokio::test]
    async fn should_answer_a_refusal_in_readable_headers_whatever_text_it_quotes(
        text_len: usize,
        fits: bool,
    ) {
        let refusal = pattern_refusal(text_len);
        let (status, possibly_accepted) =
            classified_broadcast(vec![refused_at_check_tx(&refusal, Some(2))]).await;

        assert!(headers_size(status.clone()) <= MAX_ERROR_HEADERS_SIZE);
        assert!(!possibly_accepted);
        assert_eq!(status.code(), Code::InvalidArgument);
        assert_eq!(status.metadata().get("code").unwrap(), "10101");
        assert_eq!(status.metadata().get("dash-batch-item-index").unwrap(), "2");
        assert!(
            status.message().starts_with(r#"JsonSchemaError: "aaa"#)
                && status
                    .message()
                    .ends_with(r#"aaC" does not match "^[a-z]*$", path: /label"#),
            "{}",
            status.message()
        );

        let received = consensus_error_of(&status).expect("the consensus error");
        assert_eq!(received.code(), 10101);
        assert_eq!(received == refusal, fits);
        let ConsensusError::BasicError(BasicError::JsonSchemaError(received)) = received else {
            panic!("the refusal is a schema error");
        };
        assert_eq!(received.keyword(), "pattern");
        assert_eq!(received.instance_path(), "/label");
        assert_eq!(
            received.params(),
            &platform_value!({ "pattern": "^[a-z]*$" })
        );
    }

    /// The HTTP/2 client under the native SDKs drops a response whose headers are over 16 KiB.
    #[tokio::test]
    async fn should_let_a_native_client_read_a_refusal_whatever_text_it_quotes() {
        let lengths = [900, 1_700, 2_000, 50_000];
        let stub = StubTenderdash::start(
            lengths
                .iter()
                .map(|len| refused_at_check_tx(&pattern_refusal(*len), None))
                .collect(),
        )
        .await;
        let service = PlatformServiceImpl::with_test_tenderdash(&stub.url);
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind DAPI");
        let address = listener.local_addr().expect("DAPI address");
        let server = tokio::spawn(
            tonic::transport::Server::builder()
                .add_service(PlatformServer::new(service))
                .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener)),
        );
        let mut client = PlatformClient::connect(format!("http://{address}"))
            .await
            .expect("connect to DAPI");

        for len in lengths {
            let status = client
                .broadcast_state_transition(BroadcastStateTransitionRequest {
                    witness: Vec::new(),
                    state_transition: vec![1],
                })
                .await
                .expect_err("the transition is refused");
            assert_eq!(status.code(), Code::InvalidArgument, "{len}: {status:?}");
            assert_eq!(
                consensus_error_of(&status).map(|error| error.code()),
                Some(10101),
                "{len}"
            );
        }
        server.abort();
    }

    /// An error DPP cannot shorten is left out, and the code and its text still arrive.
    #[tokio::test]
    async fn should_send_the_code_and_text_of_a_refusal_too_long_to_decode() {
        let refusal = ConsensusError::from(ValueError::new_from_string(
            "too_many_requests ".repeat(500),
        ));
        let (status, possibly_accepted) =
            classified_broadcast(vec![refused_at_check_tx(&refusal, Some(1))]).await;

        assert!(headers_size(status.clone()) <= MAX_ERROR_HEADERS_SIZE);
        assert!(!possibly_accepted);
        assert_eq!(status.code(), Code::InvalidArgument);
        assert_eq!(
            status.metadata().get("code").unwrap(),
            &refusal.code().to_string()
        );
        assert_eq!(status.metadata().get("dash-batch-item-index").unwrap(), "1");
        assert!(consensus_error_of(&status).is_none());
        assert!(status.message().contains("too_many_requests"));
    }

    /// The client tells a failed CheckTx by Drive's text still being encoded, so a long one is
    /// shortened inside the encoding.
    #[tokio::test]
    async fn should_keep_a_long_failed_check_tx_readable() {
        let text = format!("storage: {}: the end", "x".repeat(20_000));
        let (status, possibly_accepted) = classified_broadcast(vec![json!({
            "result": {"code": 13, "data": "", "info": drive_error_info(&text)}
        })])
        .await;

        assert!(headers_size(status.clone()) <= MAX_ERROR_HEADERS_SIZE);
        assert_internal_with_code(&status, "13");
        assert!(!possibly_accepted);
        let received = TransportError::Grpc(status)
            .check_tx_internal_error()
            .expect("Drive's text");
        assert!(received.starts_with("storage: xxx") && received.ends_with("x: the end"));
    }
}
