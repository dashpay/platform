use base64::{engine, prelude::Engine as _};
use dapi_grpc::platform::v0::{
    StateTransitionBroadcastError, WaitForStateTransitionResultResponse,
};
use dpp::{consensus::ConsensusError, serialization::PlatformDeserializableUntrusted};
use std::{borrow::Cow, fmt::Debug, str::FromStr};
use tonic::{Code, metadata::MetadataValue};

use crate::DapiError;

pub(super) const TX_ALREADY_COMMITTED: i64 = -32006;
const TX_ALREADY_COMMITTED_MESSAGE: &str = "Tx already committed";
const COMMITTED_HEIGHT_HEADER: &str = "dash-committed-height";

#[derive(Clone, serde::Serialize)]
pub struct TenderdashStatus {
    pub code: i64,
    /// human-readable error message; will be put into `data` field
    /// Access using [`TenderdashStatus::grpc_message()`].
    pub message: Option<String>,
    /// CBOR-encoded dpp ConsensusError
    pub consensus_error: Option<Vec<u8>>,
    /// Original JSON-RPC data for a committed duplicate.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) data: Option<Box<serde_json::Value>>,
    /// Unverified commit height reported by Tenderdash.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub committed_height: Option<u64>,
}

impl TenderdashStatus {
    /// Construct a Tenderdash status wrapper, validating consensus error payloads upfront.
    pub fn new(code: i64, message: Option<String>, consensus_error: Option<Vec<u8>>) -> Self {
        // sanity check: consensus_error must deserialize to ConsensusError if present
        if let Some(ref bytes) = consensus_error
            && ConsensusError::deserialize_from_bytes_untrusted(bytes).is_err()
        {
            tracing::debug!(
                data = hex::encode(bytes),
                "TenderdashStatus consensus_error failed to deserialize to ConsensusError"
            );
        }
        Self {
            code,
            message,
            consensus_error,
            data: None,
            committed_height: None,
        }
    }

    /// Whether Tenderdash answered that this node does not hold the height it was asked for.
    pub fn is_missing_height(&self) -> bool {
        self.message
            .as_deref()
            .is_some_and(|message| is_missing_height_message(&message.trim().to_lowercase()))
    }

    /// Convert the Tenderdash status into a gRPC `tonic::Status` with enriched metadata.
    pub fn to_status(&self) -> tonic::Status {
        let status_code = self.grpc_code();
        let status_message = self.grpc_message();

        // The committed-duplicate code takes precedence over legacy message matching.
        if self.code != TX_ALREADY_COMMITTED
            && let Some(dapi_error) = map_tenderdash_message(&status_message)
            && !matches!(dapi_error, DapiError::TenderdashClientError(_))
        {
            return dapi_error.to_status();
        }

        let mut status: tonic::Status = tonic::Status::new(status_code, status_message);

        self.write_grpc_metadata(status.metadata_mut());

        status
    }

    /// Populate metadata fields expected by clients consuming Drive/Tenderdash errors.
    fn write_grpc_metadata(&self, metadata: &mut tonic::metadata::MetadataMap) {
        // A commit height is meaningful only for a committed duplicate.
        let mut status = Cow::Borrowed(self);
        if self.code != TX_ALREADY_COMMITTED && self.committed_height.is_some() {
            status.to_mut().committed_height = None;
        }
        let mut serialized_drive_error_data = Vec::new();
        ciborium::ser::into_writer(status.as_ref(), &mut serialized_drive_error_data)
            .inspect_err(|e| {
                tracing::debug!("Failed to serialize drive error data bin: {}", e);
            })
            .ok();

        metadata.insert_bin(
            "drive-error-data-bin",
            MetadataValue::from_bytes(&serialized_drive_error_data),
        );

        if let Some(height) = status.committed_height {
            metadata.insert(COMMITTED_HEIGHT_HEADER, MetadataValue::from(height));
        }

        // Expose the JSON-RPC or consensus error code directly for clients.
        metadata.insert(
            "code",
            MetadataValue::from_str(&self.code.to_string())
                .unwrap_or_else(|_| MetadataValue::from_static("0")),
        );

        if let Some(consensus_error) = &self.consensus_error {
            // Add consensus error metadata
            metadata.insert_bin(
                "dash-serialized-consensus-error-bin",
                MetadataValue::from_bytes(consensus_error),
            );
        }
    }

    /// Derive an end-user message, preferring explicit message over consensus error details.
    fn grpc_message(&self) -> String {
        if let Some(message) = &self.message {
            return message.clone();
        }

        if self.code == TX_ALREADY_COMMITTED {
            return TX_ALREADY_COMMITTED_MESSAGE.to_owned();
        }

        if let Some(consensus_error_bytes) = &self.consensus_error
            && let Ok(consensus_error) = ConsensusError::deserialize_from_bytes_untrusted(
                consensus_error_bytes,
            )
            .inspect_err(|e| {
                tracing::debug!("Failed to deserialize consensus error: {}", e);
            })
        {
            return consensus_error.to_string();
        }

        format!("Unknown error with code {}", self.code)
    }

    /// map gRPC code from Tenderdash to tonic::Code.
    ///
    /// See packages/rs-dpp/src/errors/consensus/codes.rs for possible codes.
    fn grpc_code(&self) -> Code {
        let code = Code::from_i32(self.code as i32);
        if code != Code::Unknown {
            return code;
        }

        match self.code {
            TX_ALREADY_COMMITTED => Code::AlreadyExists,
            17..10000 => Code::Unknown,
            10000..20000 => Code::InvalidArgument,
            20000..30000 => Code::Unauthenticated,
            30000..40000 => Code::FailedPrecondition,
            40000..50000 => Code::InvalidArgument,
            _ => Code::Internal,
        }
    }
}

impl From<TenderdashStatus> for tonic::Response<WaitForStateTransitionResultResponse> {
    fn from(err: TenderdashStatus) -> Self {
        use dapi_grpc::platform::v0::wait_for_state_transition_result_response::*;
        let st_error = StateTransitionBroadcastError::from(err.clone());

        let message = WaitForStateTransitionResultResponse {
            version: Some(Version::V0(WaitForStateTransitionResultResponseV0 {
                metadata: None,
                result: Some(wait_for_state_transition_result_response_v0::Result::Error(
                    st_error,
                )),
            })),
        };

        let mut response = Self::new(message);

        err.write_grpc_metadata(response.metadata_mut());

        response
    }
}

impl From<TenderdashStatus> for StateTransitionBroadcastError {
    fn from(err: TenderdashStatus) -> Self {
        StateTransitionBroadcastError {
            code: err.code.clamp(0, u32::MAX as i64) as u32,
            message: err.grpc_message(),
            data: err.consensus_error.clone().unwrap_or_default(),
        }
    }
}

impl Debug for TenderdashStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TenderdashStatus")
            .field("code", &self.code)
            .field("message", &self.message)
            .field(
                "consensus_error",
                &self
                    .consensus_error
                    .as_ref()
                    .map(hex::encode)
                    .unwrap_or_else(|| "None".to_string()),
            )
            .finish()
    }
}

/// Hard cap on the length of attacker-influenceable CBOR payloads accepted
/// before decoding Tenderdash error data.
///
/// 64 KiB is comfortably above any legitimate payload. The cap bounds memory
/// only — `ciborium`'s own recursion limit (256) bounds nesting depth and
/// returns `RecursionLimitExceeded` rather than recursing into the stack.
const MAX_CBOR_INPUT_SIZE: usize = 65_536;

// `ciborium` caps recursion at depth 256 and returns
// `Error::RecursionLimitExceeded` (a normal `Err`, not a panic) for deeper
// input, so a hostile peer cannot exhaust the stack here.
fn decode_cbor_value(bytes: &[u8]) -> Option<ciborium::Value> {
    ciborium::de::from_reader::<ciborium::Value, _>(bytes).ok()
}

/// Decode a potentially unpadded base64 string used by Tenderdash error payloads.
///
/// This is a pure decoder: callers decide whether and at what level to log a
/// failure (some treat decode failure as the expected fall-through path, others
/// want to surface the decoder error).
pub(crate) fn base64_decode(input: &str) -> Option<Vec<u8>> {
    static BASE64: engine::GeneralPurpose = {
        let b64_config = engine::GeneralPurposeConfig::new()
            .with_decode_allow_trailing_bits(true)
            .with_encode_padding(false)
            .with_decode_padding_mode(engine::DecodePaddingMode::Indifferent);

        engine::GeneralPurpose::new(&base64::alphabet::STANDARD, b64_config)
    };
    BASE64.decode(input).ok()
}

/// Walk a nested CBOR map by following the provided key path.
//
// MIRROR: keep in sync with `extract_drive_error_message` in
// packages/rs-sdk/src/error.rs.
fn walk_cbor_for_key<'a>(data: &'a ciborium::Value, keys: &[&str]) -> Option<&'a ciborium::Value> {
    if keys.is_empty() {
        tracing::trace!(?data, "found value, returning");
        return Some(data);
    }

    let current_key = keys[0];
    let rest_keys = &keys[1..];

    let map = data.as_map().or_else(|| {
        tracing::trace!(?data, "Not a CBOR map, cannot walk for key: {:?}", keys);
        None
    })?;

    for (k, v) in map {
        if let ciborium::Value::Text(key_str) = k
            && key_str == current_key
        {
            let found = walk_cbor_for_key(v, rest_keys);
            return found;
        }
    }

    tracing::trace!(?keys, "Key not found in CBOR map: {:?}", keys);
    None
}

/// Decode Tenderdash consensus error metadata from base64 CBOR into raw consensus bytes.
pub(super) fn decode_consensus_error(info_base64: String) -> Option<Vec<u8>> {
    use ciborium::value::Value;

    let len = base64::decoded_len_estimate(info_base64.len());
    if len > MAX_CBOR_INPUT_SIZE {
        tracing::debug!(
            len,
            max = MAX_CBOR_INPUT_SIZE,
            "consensus error info exceeds CBOR size cap; refusing to decode"
        );
        return None;
    }

    tracing::trace!(?info_base64, "decode_consensus_error: received info");
    let decoded_bytes = base64_decode(&info_base64).or_else(|| {
        tracing::debug!("Failed to base64-decode consensus error info");
        None
    })?;

    tracing::trace!(hex = %hex::encode(&decoded_bytes), len = decoded_bytes.len(), "decode_consensus_error: base64 decoded bytes");
    let raw_value: Value = decode_cbor_value(&decoded_bytes).or_else(|| {
        tracing::debug!("Failed to decode drive error info from CBOR");
        None
    })?;

    tracing::trace!("Drive error info CBOR value: {:?}", raw_value);

    let serialized_error = walk_cbor_for_key(&raw_value, &["data", "serializedError"])?
        .as_array()?
        .iter()
        .map(|v| {
            v.as_integer().and_then(|n| {
                u8::try_from(n)
                    .inspect_err(|e| {
                        tracing::debug!("Non-u8 value in serializedError array: {}", e);
                    })
                    .ok()
            })
        })
        .collect::<Option<Vec<u8>>>()
        .or_else(|| {
            tracing::debug!("serializedError is not an array of integers");
            None
        })?;

    // sanity check: serialized error must deserialize to ConsensusError
    if ConsensusError::deserialize_from_bytes_untrusted(&serialized_error).is_err() {
        tracing::debug!(
            data = hex::encode(&serialized_error),
            "Drive error info 'serializedError' failed to deserialize to ConsensusError"
        );
        return None;
    }

    tracing::trace!(
        serialized_error_hex = %hex::encode(&serialized_error),
        len = serialized_error.len(),
        "decode_consensus_error: extracted consensus error bytes",
    );

    Some(serialized_error)
}

/// Best-effort decode of a Tenderdash `data` field: base64 → CBOR map →
/// `message` text. Returns `None` whenever any step fails (input is plain
/// text, base64 of non-CBOR, or CBOR without a `message` key) so the caller
/// can fall back to the raw string. The base64 step accepts any base64-
/// shaped input; non-CBOR bytes are filtered out by the CBOR step.
fn decode_data_message(data: &str) -> Option<String> {
    if data.len() > MAX_CBOR_INPUT_SIZE {
        tracing::debug!(
            len = data.len(),
            max = MAX_CBOR_INPUT_SIZE,
            "data field exceeds CBOR size cap; refusing to decode"
        );
        return None;
    }
    // Failure of either step is the expected fall-through for plain-text data
    // fields, so we deliberately do not log here — `base64_decode` is a pure
    // decoder and CBOR failure on plain text is normal.
    let decoded_bytes = base64_decode(data)?;

    let raw_value = decode_cbor_value(&decoded_bytes)?;

    walk_cbor_for_key(&raw_value, &["message"])
        .and_then(|v| v.as_text())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
}

impl From<serde_json::Value> for TenderdashStatus {
    // Convert from a JSON error object returned by Tenderdash RPC, typically in the `error` field of a JSON-RPC response.
    fn from(value: serde_json::Value) -> Self {
        if let Some(object) = value.as_object() {
            let code = object
                .get("code")
                .and_then(|c| c.as_i64())
                .unwrap_or_else(|| {
                    tracing::debug!("Tenderdash error missing 'code' field, defaulting to 0");
                    0
                });
            let raw_message = object.get("message").and_then(|m| m.as_str());
            let (data, committed_height) = if code == TX_ALREADY_COMMITTED {
                let data = object.get("data");
                let committed_height = data
                    .and_then(serde_json::Value::as_str)
                    .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
                    .and_then(|s| s.parse().ok());
                (data.cloned().map(Box::new), committed_height)
            } else {
                (None, None)
            };
            // Legacy internal errors carry their useful text in data.
            let message = if code == TX_ALREADY_COMMITTED {
                Some(
                    raw_message
                        .filter(|m| !m.trim().is_empty())
                        .unwrap_or(TX_ALREADY_COMMITTED_MESSAGE)
                        .to_owned(),
                )
            } else if raw_message
                .map(str::trim)
                .is_none_or(|m| m.is_empty() || m.eq_ignore_ascii_case("Internal error"))
            {
                object
                    .get("data")
                    .and_then(|d| d.as_str())
                    .map(|s| decode_data_message(s).unwrap_or_else(|| s.to_string()))
            } else {
                raw_message.map(|s| s.trim().to_owned())
            };

            // info contains additional error details, possibly including consensus error
            let consensus_error = object
                .get("info")
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .and_then(decode_consensus_error);

            Self {
                code,
                message,
                consensus_error,
                data,
                committed_height,
            }
        } else {
            tracing::debug!("Tenderdash error is not an object: {:?}", value);
            Self {
                code: u32::MAX as i64,
                message: Some("Invalid error object from Tenderdash".to_string()),
                consensus_error: None,
                data: None,
                committed_height: None,
            }
        }
    }
}

/// Build a `ResourceExhausted` status carrying `ratelimit-reset` so clients
/// set this node aside for `reset_secs` instead of putting it on the
/// health-ban ladder.
pub(super) fn resource_exhausted_with_reset(
    message: impl Into<String>,
    reset_secs: u64,
) -> DapiError {
    let mut status = tonic::Status::resource_exhausted(message);
    status
        .metadata_mut()
        .insert("ratelimit-reset", MetadataValue::from(reset_secs));
    DapiError::Status(status)
}

fn parse_retry_after_secs(msg: &str) -> Option<u64> {
    let rest = msg.split_once("retry_after_secs=")?.1;
    let token = rest
        .split(|c: char| c.is_whitespace() || matches!(c, ';' | ',' | ')' | ']'))
        .next()?;
    token.parse::<u64>().ok().filter(|&secs| secs > 0)
}

// Map some common Tenderdash error messages to DapiError variants
pub(super) fn map_tenderdash_message(message: &str) -> Option<DapiError> {
    let msg = message.trim().to_lowercase();
    if msg == "tx already exists in cache" {
        return Some(DapiError::AlreadyExists(msg.to_string()));
    }

    if msg.starts_with("tx from the same sender already exists in mempool") {
        tracing::debug!(
            refusal = "duplicate_sender",
            "Mapping Tenderdash CheckTx admission refusal"
        );
        return Some(DapiError::FailedPrecondition(
            "not accepted: another state transition with the same unique identifier, such as the same identity nonce, is already pending on this node; check the result of the earlier submission before retrying"
                .to_string(),
        ));
    }

    if msg.contains("check tx admission for this identity nonce is cooling down") {
        let retry_after_secs = parse_retry_after_secs(&msg);
        tracing::debug!(
            refusal = "identity_nonce_cooldown",
            retry_after_secs,
            "Mapping Drive CheckTx admission refusal"
        );
        let mapped = match retry_after_secs {
            Some(seconds) => format!(
                "not accepted: verification for this identity nonce started on this node recently; check the result of the earlier submission and retry after {seconds} seconds if it did not succeed"
            ),
            None => "not accepted: verification for this identity nonce started on this node recently; check the result of the earlier submission and retry later if it did not succeed"
                .to_string(),
        };
        return Some(DapiError::FailedPrecondition(mapped));
    }

    if msg.contains("check tx verification capacity is temporarily unavailable") {
        tracing::debug!(
            refusal = "verification_busy",
            "Mapping Drive CheckTx admission refusal"
        );
        return Some(resource_exhausted_with_reset(
            "state transition verification capacity is temporarily unavailable; retry",
            1,
        ));
    }

    if msg.starts_with("tx too large.") {
        let message = msg.replace("tx too large.", "").trim().to_string();
        return Some(DapiError::InvalidArgument(
            "state transition is too large. ".to_string() + &message,
        ));
    }

    if msg.starts_with("mempool is full") {
        tracing::debug!(
            refusal = "mempool_full",
            "Mapping Tenderdash CheckTx admission refusal"
        );
        return Some(resource_exhausted_with_reset(msg, 5));
    }

    if msg.contains("context deadline exceeded") {
        return Some(DapiError::Timeout(
            "broadcasting state transition is timed out".to_string(),
        ));
    }

    if msg.contains("too_many_requests") {
        return Some(DapiError::ResourceExhausted(
            "tenderdash is not responding: too many requests".to_string(),
        ));
    }

    if msg.starts_with("broadcast confirmation not received:") {
        return Some(DapiError::Timeout(msg.to_string()));
    }

    // Left as Internal, the client would ban a healthy node for it.
    if is_missing_height_message(&msg) {
        return Some(DapiError::NotFound(msg.to_string()));
    }
    None
}

/// Tenderdash's answers when this node lacks a height, because it is behind or was
/// state-synced. Expects a message that is already trimmed and lowercase.
fn is_missing_height_message(message: &str) -> bool {
    message.starts_with("height must be less than or equal to the head")
        || message.starts_with("height is not available")
        || message.starts_with("could not find results for height")
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::{serialization::PlatformSerializableWithPlatformVersion, version::PlatformVersion};
    use serde::Deserialize;

    fn setup_tracing() {
        let _ = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_test_writer()
            .try_init();
    }

    #[derive(Deserialize)]
    struct DriveErrorDataBinMetadata {
        code: i64,
    }

    #[test]
    fn to_status_sets_expected_metadata() {
        setup_tracing();

        let consensus_error = ConsensusError::DefaultError;
        let original_consensus_error_bytes = consensus_error
            .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
            .expect("should serialize");

        let status = TenderdashStatus::new(
            42,
            Some("metadata test".to_string()),
            Some(original_consensus_error_bytes.clone()),
        )
        .to_status();

        let metadata = status.metadata();

        let drive_error_bytes = metadata
            .get_bin("drive-error-data-bin")
            .inspect(|v| {
                tracing::debug!(?v, "drive-error-data-bin metadata");
            })
            .expect("missing drive-error-data-bin metadata")
            .to_bytes()
            .expect("drive-error-data-bin should be valid bytes");
        let drive_error: DriveErrorDataBinMetadata =
            ciborium::de::from_reader(drive_error_bytes.as_ref())
                .expect("drive-error-data-bin should deserialize");
        assert_eq!(drive_error.code, 42);

        let consensus_error_bytes = metadata
            .get_bin("dash-serialized-consensus-error-bin")
            .expect("missing consensus error metadata")
            .to_bytes()
            .expect("consensus error metadata should be valid bytes");
        assert_eq!(
            consensus_error_bytes.as_ref(),
            original_consensus_error_bytes.as_slice()
        );
    }
    #[test_case::test_case(
        "oWRkYXRhoW9zZXJpYWxpemVkRXJyb3KYIgMAGCwYHRgeGIoYwhh+GHwYvRhmGJ0UGNUYuhjlARjgGN0YmBhkERinGB0YPRh5GDIMGBkWGLcYfhMYzg=="; "info_fixture_1"
    )]
    fn test_info_fixture(info_base64: &str) {
        setup_tracing();
        let decoded = decode_consensus_error(info_base64.to_string())
            .expect("decode consensus error from fixture");
        ConsensusError::deserialize_from_bytes_untrusted(&decoded).expect("should deserialize");
    }

    // -- map_tenderdash_message tests --

    #[test]
    fn should_report_a_block_the_node_lacks_as_not_found() {
        for error in [
            "height must be less than or equal to the head of the node's blockchain (requested height: 9, blockchain height: 3)",
            "height is not available (requested height: 2, base height: 7)",
            "could not find results for height #7",
        ] {
            let status = TenderdashStatus::from(serde_json::json!({
                "code": -32603,
                "message": "Internal error",
                "data": error,
            }))
            .to_status();
            assert_eq!(status.code(), tonic::Code::NotFound, "{error}");
        }
    }

    #[test]
    fn map_tenderdash_message_tx_already_exists() {
        let result = map_tenderdash_message("tx already exists in cache");
        assert!(result.is_some());
        assert!(matches!(
            result.expect("should map to AlreadyExists"),
            DapiError::AlreadyExists(_)
        ));
    }

    #[test]
    fn map_tenderdash_message_tx_too_large() {
        let result = map_tenderdash_message("tx too large. Max size: 100kb");
        assert!(result.is_some());
        match result.expect("should map to InvalidArgument") {
            DapiError::InvalidArgument(msg) => {
                assert!(msg.contains("state transition is too large"));
            }
            other => panic!("expected InvalidArgument, got {:?}", other),
        }
    }

    #[test]
    fn map_tenderdash_message_mempool_full() {
        for input in [
            "mempool is full",
            "Mempool is full: number of txs 100 (max: 100), total txs bytes 5000 (max: 5000)",
        ] {
            let status = map_tenderdash_message(input)
                .expect("should map mempool full")
                .to_status();
            assert_eq!(status.code(), tonic::Code::ResourceExhausted);
            assert_eq!(
                status
                    .metadata()
                    .get("ratelimit-reset")
                    .and_then(|value| value.to_str().ok()),
                Some("5")
            );
        }
    }

    #[test]
    fn map_tenderdash_message_duplicate_sender() {
        for input in [
            "Tx from the same sender already exists in mempool",
            "tx from the same sender already exists in mempool: sender \"id:1\", pending tx DEADBEEF",
        ] {
            let status = map_tenderdash_message(input)
                .expect("should map duplicate sender")
                .to_status();
            assert_eq!(status.code(), tonic::Code::FailedPrecondition);
            assert_ne!(status.code(), tonic::Code::AlreadyExists);
            assert_eq!(
                status.message(),
                "not accepted: another state transition with the same unique identifier, such as the same identity nonce, is already pending on this node; check the result of the earlier submission before retrying"
            );
            let lower = status.message().to_lowercase();
            assert!(!lower.contains("different nonce"));
            assert!(!lower.contains("different state transition"));
            assert!(status.metadata().get("ratelimit-reset").is_none());
        }
    }

    #[test]
    fn map_tenderdash_message_identity_nonce_cooldown() {
        let status = map_tenderdash_message(
            "rpc error: code = ResourceExhausted desc = check tx admission for this identity nonce is cooling down; retry_after_secs=42",
        )
        .expect("should map cooldown with retry_after_secs")
        .to_status();
        assert_eq!(status.code(), tonic::Code::FailedPrecondition);
        assert_eq!(
            status.message(),
            "not accepted: verification for this identity nonce started on this node recently; check the result of the earlier submission and retry after 42 seconds if it did not succeed"
        );
        let lower = status.message().to_lowercase();
        assert!(!lower.contains("different nonce"));
        assert!(!lower.contains("different state transition"));
        assert!(status.metadata().get("ratelimit-reset").is_none());

        for unparsable in [
            "rpc error: code = ResourceExhausted desc = check tx admission for this identity nonce is cooling down; retry_after_secs=oops",
            "rpc error: code = ResourceExhausted desc = check tx admission for this identity nonce is cooling down; retry_after_secs=0",
            "rpc error: code = ResourceExhausted desc = check tx admission for this identity nonce is cooling down",
        ] {
            let status = map_tenderdash_message(unparsable)
                .expect("should map cooldown without parsable seconds")
                .to_status();
            assert_eq!(status.code(), tonic::Code::FailedPrecondition);
            assert_eq!(
                status.message(),
                "not accepted: verification for this identity nonce started on this node recently; check the result of the earlier submission and retry later if it did not succeed"
            );
            let lower = status.message().to_lowercase();
            assert!(!lower.contains("different nonce"));
            assert!(!lower.contains("different state transition"));
        }
    }

    #[test]
    fn map_tenderdash_message_verification_busy() {
        let status = map_tenderdash_message(
            "rpc error: code = ResourceExhausted desc = check tx verification capacity is temporarily unavailable",
        )
        .expect("should map busy")
        .to_status();
        assert_eq!(status.code(), tonic::Code::ResourceExhausted);
        assert_eq!(
            status.message(),
            "state transition verification capacity is temporarily unavailable; retry"
        );
        assert_eq!(
            status
                .metadata()
                .get("ratelimit-reset")
                .and_then(|value| value.to_str().ok()),
            Some("1")
        );
    }

    #[test]
    fn should_map_tenderdash_rpc_error_objects() {
        let cases = [
            (
                serde_json::json!({
                    "code": -32010,
                    "message": "Tx from the same sender already exists in mempool",
                    "data": "tx from the same sender already exists in mempool: sender \"id:1\", pending tx DEADBEEF",
                }),
                tonic::Code::FailedPrecondition,
                None,
                "already pending on this node",
            ),
            (
                serde_json::json!({
                    "code": -32002,
                    "message": "Mempool is full",
                    "data": "mempool is full: number of txs 100 (max: 100), total txs bytes 5000 (max: 5000)",
                }),
                tonic::Code::ResourceExhausted,
                Some("5"),
                "mempool is full",
            ),
            (
                serde_json::json!({
                    "code": -32603,
                    "message": "Internal error",
                    "data": "rpc error: code = ResourceExhausted desc = check tx admission for this identity nonce is cooling down; retry_after_secs=42",
                }),
                tonic::Code::FailedPrecondition,
                None,
                "retry after 42 seconds",
            ),
            (
                serde_json::json!({
                    "code": -32603,
                    "message": "Internal error",
                    "data": "rpc error: code = ResourceExhausted desc = check tx verification capacity is temporarily unavailable",
                }),
                tonic::Code::ResourceExhausted,
                Some("1"),
                "temporarily unavailable; retry",
            ),
        ];

        for (error_json, expected_code, expected_reset, expected_substr) in cases {
            let status = TenderdashStatus::from(error_json.clone()).to_status();
            assert_eq!(status.code(), expected_code, "error object: {error_json}");
            assert!(
                status.message().contains(expected_substr),
                "expected {:?} in {:?} for {error_json}",
                expected_substr,
                status.message()
            );
            assert_eq!(
                status
                    .metadata()
                    .get("ratelimit-reset")
                    .and_then(|value| value.to_str().ok()),
                expected_reset,
                "ratelimit-reset mismatch for {error_json}"
            );
            assert!(
                status.metadata().get("code").is_none(),
                "mapped admission refusal must not carry Drive code metadata: {error_json}"
            );
            assert!(
                status.metadata().get_bin("drive-error-data-bin").is_none(),
                "mapped admission refusal must not carry drive-error-data-bin: {error_json}"
            );
            assert!(
                status
                    .metadata()
                    .get_bin("dash-serialized-consensus-error-bin")
                    .is_none(),
                "mapped admission refusal must not carry consensus error metadata: {error_json}"
            );
        }
    }

    #[test]
    fn should_map_committed_transaction_by_code_and_keep_its_message() {
        for (message, expected) in [
            (Some("Tx already committed"), "Tx already committed"),
            (None, "Tx already committed"),
            (Some(""), "Tx already committed"),
            (Some("Internal error"), "Internal error"),
            (Some("Mempool is full"), "Mempool is full"),
            (
                Some("tx already exists in cache"),
                "tx already exists in cache",
            ),
        ] {
            let mut error = serde_json::json!({"code": -32006, "data": "12345"});
            if let Some(message) = message {
                error["message"] = serde_json::json!(message);
            }
            let error = TenderdashStatus::from(error);
            assert_eq!(error.code, -32006);
            let status = error.to_status();
            assert_eq!(status.code(), Code::AlreadyExists, "message: {message:?}");
            assert_eq!(error.message.as_deref(), Some(expected));
            assert_eq!(status.message(), expected);
            assert_eq!(status.metadata().get("code").unwrap(), "-32006");
            assert_eq!(
                status.metadata().get("dash-committed-height").unwrap(),
                "12345"
            );
            assert!(status.metadata().get("ratelimit-reset").is_none());
            let details = drive_error_details(&status);
            assert_eq!(details["code"], -32006);
            assert_eq!(details["message"], expected);
            assert_eq!(details["data"], "12345");
            assert_eq!(details["committed_height"], 12345);
        }
    }

    #[test]
    fn should_expose_only_ascii_decimal_commit_heights_in_range() {
        for (raw, expected) in [
            ("", None),
            ("abc", None),
            ("-1", None),
            ("+1", None),
            (" 1", None),
            ("١", None),
            ("18446744073709551616", None),
            ("0", Some(0)),
            ("00123", Some(123)),
            ("18446744073709551615", Some(u64::MAX)),
        ] {
            let status = TenderdashStatus::from(serde_json::json!({"code": -32006, "data": raw}))
                .to_status();
            assert_eq!(
                status
                    .metadata()
                    .get("dash-committed-height")
                    .map(|v| v.to_str().unwrap().to_owned()),
                expected.map(|height| height.to_string()),
                "data: {raw:?}"
            );
            let details = drive_error_details(&status);
            assert_eq!(
                details.get("committed_height"),
                expected.map(serde_json::Value::from).as_ref()
            );
        }

        for error in [
            serde_json::json!({"code": -32006, "data": 12345}),
            serde_json::json!({"code": -32006}),
            serde_json::json!({"code": -32603, "message": "Internal error", "data": "12345"}),
        ] {
            let status = TenderdashStatus::from(error).to_status();
            assert!(status.metadata().get("dash-committed-height").is_none());
            assert!(
                drive_error_details(&status)
                    .get("committed_height")
                    .is_none()
            );
        }
    }

    fn drive_error_details(status: &tonic::Status) -> serde_json::Value {
        let bytes = status
            .metadata()
            .get_bin("drive-error-data-bin")
            .unwrap()
            .to_bytes()
            .unwrap();
        ciborium::from_reader(bytes.as_ref()).unwrap()
    }

    #[test]
    fn should_suppress_commit_height_for_a_manually_constructed_non_committed_status() {
        let mut error = TenderdashStatus::new(-32000, Some("legacy error".to_owned()), None);
        error.committed_height = Some(12345);
        let status = error.to_status();
        assert!(status.metadata().get("dash-committed-height").is_none());
        assert!(
            drive_error_details(&status)
                .get("committed_height")
                .is_none()
        );
    }

    #[test]
    fn map_tenderdash_message_context_deadline() {
        let result = map_tenderdash_message("rpc error: context deadline exceeded");
        assert!(result.is_some());
        match result.expect("should map to Timeout") {
            DapiError::Timeout(msg) => {
                assert!(msg.contains("timed out"));
            }
            other => panic!("expected Timeout, got {:?}", other),
        }
    }

    #[test]
    fn map_tenderdash_message_too_many_requests() {
        let result = map_tenderdash_message("too_many_requests");
        assert!(result.is_some());
        assert!(matches!(
            result.expect("should map to ResourceExhausted"),
            DapiError::ResourceExhausted(_)
        ));
    }

    #[test]
    fn map_tenderdash_message_broadcast_confirmation() {
        let result =
            map_tenderdash_message("broadcast confirmation not received: timed out waiting");
        assert!(result.is_some());
        assert!(matches!(
            result.expect("should map to Timeout"),
            DapiError::Timeout(_)
        ));
    }

    #[test]
    fn should_recognize_the_heights_a_node_does_not_hold() {
        let status = |message: &str| TenderdashStatus::new(-32603, Some(message.to_string()), None);

        for message in [
            "height must be less than or equal to the head of the node's blockchain",
            "height is not available",
            "Could not find results for height #7",
        ] {
            assert!(status(message).is_missing_height(), "{message}");
        }
        assert!(!status("some random error").is_missing_height());
        assert!(!TenderdashStatus::new(-32603, None, None).is_missing_height());
    }

    #[test]
    fn map_tenderdash_message_unknown_returns_none() {
        assert!(map_tenderdash_message("some random error").is_none());
    }

    // -- TenderdashStatus grpc_code tests --

    #[test]
    fn grpc_code_standard_codes() {
        // OK = 0
        let status = TenderdashStatus::new(0, Some("ok".to_string()), None);
        assert_eq!(status.to_status().code(), tonic::Code::Ok);

        // InvalidArgument = 3
        let status = TenderdashStatus::new(3, Some("bad".to_string()), None);
        assert_eq!(status.to_status().code(), tonic::Code::InvalidArgument);
    }

    #[test]
    fn grpc_code_consensus_ranges() {
        // 10000..20000 => InvalidArgument
        let status = TenderdashStatus::new(10001, Some("consensus".to_string()), None);
        assert_eq!(status.to_status().code(), tonic::Code::InvalidArgument);

        // 20000..30000 => Unauthenticated
        let status = TenderdashStatus::new(25000, Some("auth".to_string()), None);
        assert_eq!(status.to_status().code(), tonic::Code::Unauthenticated);

        // 30000..40000 => FailedPrecondition
        let status = TenderdashStatus::new(35000, Some("precond".to_string()), None);
        assert_eq!(status.to_status().code(), tonic::Code::FailedPrecondition);

        // 40000..50000 => InvalidArgument
        let status = TenderdashStatus::new(45000, Some("validation".to_string()), None);
        assert_eq!(status.to_status().code(), tonic::Code::InvalidArgument);
    }

    #[test]
    fn grpc_code_out_of_range_returns_internal() {
        let status = TenderdashStatus::new(99999, Some("unknown".to_string()), None);
        assert_eq!(status.to_status().code(), tonic::Code::Internal);
    }

    // -- TenderdashStatus grpc_message tests --

    #[test]
    fn grpc_message_prefers_explicit_message() {
        let status = TenderdashStatus::new(1, Some("explicit msg".to_string()), None);
        let tonic_status = status.to_status();
        assert_eq!(tonic_status.message(), "explicit msg");
    }

    #[test]
    fn grpc_message_fallback_to_unknown_error() {
        let status = TenderdashStatus::new(42, None, None);
        let tonic_status = status.to_status();
        assert!(tonic_status.message().contains("42"));
    }

    // -- TenderdashStatus::from(Value) tests --

    #[test]
    fn from_json_value_with_code_and_message() {
        let value = serde_json::json!({"code": 10, "message": "test error"});
        let status = TenderdashStatus::from(value);
        assert_eq!(status.code, 10);
        assert_eq!(status.message.as_deref(), Some("test error"));
    }

    #[test]
    fn from_json_value_missing_code_defaults_to_zero() {
        let value = serde_json::json!({"message": "no code"});
        let status = TenderdashStatus::from(value);
        assert_eq!(status.code, 0);
    }

    #[test]
    fn from_json_value_empty_message_uses_data() {
        let value = serde_json::json!({"code": 1, "message": "", "data": "detail from data"});
        let status = TenderdashStatus::from(value);
        assert_eq!(status.message.as_deref(), Some("detail from data"));
    }

    #[test]
    fn from_json_value_internal_error_message_uses_data() {
        let value =
            serde_json::json!({"code": 1, "message": "Internal error", "data": "real detail"});
        let status = TenderdashStatus::from(value);
        assert_eq!(status.message.as_deref(), Some("real detail"));
    }

    #[test]
    fn from_json_value_non_object() {
        let value = serde_json::json!("not an object");
        let status = TenderdashStatus::from(value);
        assert_eq!(status.code, u32::MAX as i64);
        assert!(
            status
                .message
                .as_deref()
                .expect("message should be present for non-object input")
                .contains("Invalid error object")
        );
    }

    // -- TenderdashStatus Debug --

    #[test]
    fn tenderdash_status_debug_format() {
        let status = TenderdashStatus::new(42, Some("msg".to_string()), Some(vec![0xab, 0xcd]));
        let debug_str = format!("{:?}", status);
        assert!(debug_str.contains("42"));
        assert!(debug_str.contains("msg"));
        assert!(debug_str.contains("abcd")); // hex encoded consensus error
    }

    #[test]
    fn tenderdash_status_debug_no_consensus_error() {
        let status = TenderdashStatus::new(0, None, None);
        let debug_str = format!("{:?}", status);
        assert!(debug_str.contains("None"));
    }

    // -- base64_decode tests --

    #[test]
    fn base64_decode_valid() {
        let decoded = base64_decode("aGVsbG8=");
        assert_eq!(decoded, Some(b"hello".to_vec()));
    }

    #[test]
    fn base64_decode_invalid() {
        let decoded = base64_decode("!!!not valid base64!!!");
        assert!(decoded.is_none());
    }

    #[test]
    fn base64_decode_unpadded() {
        // "hello" base64 without padding
        let decoded = base64_decode("aGVsbG8");
        assert_eq!(decoded, Some(b"hello".to_vec()));
    }

    // -- decode_consensus_error with invalid data --

    #[test]
    fn decode_consensus_error_invalid_base64() {
        assert!(decode_consensus_error("!!!".to_string()).is_none());
    }

    #[test]
    fn decode_consensus_error_not_cbor() {
        // Valid base64 but not valid CBOR
        let b64 = base64::prelude::BASE64_STANDARD.encode(b"not cbor data");
        assert!(decode_consensus_error(b64).is_none());
    }

    // -- From<TenderdashStatus> for StateTransitionBroadcastError --

    #[test]
    fn tenderdash_status_to_broadcast_error() {
        let status = TenderdashStatus::new(42, Some("broadcast err".to_string()), None);
        let broadcast_err: StateTransitionBroadcastError = status.into();
        assert_eq!(broadcast_err.code, 42);
        assert_eq!(broadcast_err.message, "broadcast err");
    }

    #[test]
    fn tenderdash_status_to_broadcast_error_clamps_negative_code() {
        let status = TenderdashStatus::new(-1, Some("neg".to_string()), None);
        let broadcast_err: StateTransitionBroadcastError = status.into();
        assert_eq!(broadcast_err.code, 0);
    }

    // -- to_status with map_tenderdash_message shortcut --

    #[test]
    fn to_status_maps_known_tenderdash_message() {
        let status = TenderdashStatus::new(0, Some("tx already exists in cache".to_string()), None);
        let tonic_status = status.to_status();
        // "tx already exists in cache" maps to AlreadyExists, which maps to already_exists
        assert_eq!(tonic_status.code(), tonic::Code::AlreadyExists);
    }

    // -- decode_data_message tests --

    #[test]
    fn decode_data_message_plain_text_returns_none() {
        // Plain text that is not base64 CBOR → returns None so the caller
        // can fall back to using the raw string.
        assert!(super::decode_data_message("just plain text").is_none());
    }

    #[test]
    fn decode_data_message_base64_cbor_with_message() {
        // CBOR: {"message": "hello world"}
        let cbor_bytes = {
            let mut buf = Vec::new();
            ciborium::ser::into_writer(
                &ciborium::Value::Map(vec![(
                    ciborium::Value::Text("message".to_string()),
                    ciborium::Value::Text("hello world".to_string()),
                )]),
                &mut buf,
            )
            .unwrap();
            buf
        };
        let b64 = base64::prelude::BASE64_STANDARD.encode(&cbor_bytes);
        assert_eq!(
            super::decode_data_message(&b64),
            Some("hello world".to_string())
        );
    }

    #[test]
    fn decode_data_message_empty_cbor_message_returns_none() {
        // CBOR: {"message": ""} → returns None so the caller falls back to the
        // raw `data` string instead of suppressing it with an empty message.
        let cbor_bytes = {
            let mut buf = Vec::new();
            ciborium::ser::into_writer(
                &ciborium::Value::Map(vec![(
                    ciborium::Value::Text("message".to_string()),
                    ciborium::Value::Text(String::new()),
                )]),
                &mut buf,
            )
            .unwrap();
            buf
        };
        let b64 = base64::prelude::BASE64_STANDARD.encode(&cbor_bytes);
        assert!(super::decode_data_message(&b64).is_none());
    }

    #[test]
    fn decode_data_message_base64_cbor_without_message_key() {
        // CBOR: {"data": {"serializedError": [1, 2, 3]}} — no "message" key
        let cbor_bytes = {
            let mut buf = Vec::new();
            ciborium::ser::into_writer(
                &ciborium::Value::Map(vec![(
                    ciborium::Value::Text("data".to_string()),
                    ciborium::Value::Map(vec![(
                        ciborium::Value::Text("serializedError".to_string()),
                        ciborium::Value::Array(vec![
                            ciborium::Value::Integer(1.into()),
                            ciborium::Value::Integer(2.into()),
                            ciborium::Value::Integer(3.into()),
                        ]),
                    )]),
                )]),
                &mut buf,
            )
            .unwrap();
            buf
        };
        let b64 = base64::prelude::BASE64_STANDARD.encode(&cbor_bytes);
        assert!(super::decode_data_message(&b64).is_none());
    }

    // Pathological CBOR: 60_000 nested single-pair-map openers (`0xA1`).
    // `ciborium` rejects this at its depth-256 recursion limit with a normal
    // `Err`, so the decode returns `None` without exhausting the stack.
    #[test]
    fn decode_cbor_value_rejects_deep_nesting_without_stack_exhaustion() {
        let payload = vec![0xA1u8; 60_000];
        assert!(super::decode_cbor_value(&payload).is_none());
    }

    // -- Real-world DET log fixture tests --

    #[test]
    fn from_json_value_decodes_cbor_data_field_non_unique_key() {
        setup_tracing();
        // Real fixture from DET logs: code 13 Internal, data is base64 CBOR
        // containing {"message": "storage: identity: a unique key ... non unique set [...]"}
        let data_b64 = concat!(
            "oWdtZXNzYWdleMVzdG9yYWdlOiBpZGVudGl0eTogYSB1bmlxdWUga2V5IHdpdGggdGhh",
            "dCBoYXNoIGFscmVhZHkgZXhpc3RzOiB0aGUga2V5IGFscmVhZHkgZXhpc3RzIGluIHRo",
            "ZSBub24gdW5pcXVlIHNldCBbMTM1LCAyMDIsIDE3MiwgNTMsIDE3NiwgNDUsIDE5MSwg",
            "MjcsIDUwLCAxMiwgNTAsIDIxNSwgNjUsIDEyNCwgMTQ3LCAzLCAyMDgsIDYsIDIyNiwg",
            "MTUxXQ==",
        );

        let value = serde_json::json!({
            "code": 13,
            "message": "Internal error",
            "data": data_b64,
            "info": ""
        });

        let status = TenderdashStatus::from(value);
        assert_eq!(status.code, 13);
        assert!(
            status
                .message
                .as_deref()
                .expect("message should be decoded")
                .starts_with("storage: identity: a unique key with that hash already exists"),
            "expected decoded message, got: {:?}",
            status.message
        );
        assert!(
            status
                .message
                .as_deref()
                .unwrap()
                .contains("non unique set"),
        );
        assert!(status.consensus_error.is_none());
    }

    #[test]
    fn from_json_value_decodes_cbor_data_field_unique_key() {
        setup_tracing();
        // Real fixture from DET logs: code 13 Internal, "unique set" variant
        let data_b64 = concat!(
            "oWdtZXNzYWdleMdzdG9yYWdlOiBpZGVudGl0eTogYSB1bmlxdWUga2V5IHdpdGggdGhh",
            "dCBoYXNoIGFscmVhZHkgZXhpc3RzOiB0aGUga2V5IGFscmVhZHkgZXhpc3RzIGluIHRo",
            "ZSB1bmlxdWUgc2V0IFsyMzIsIDQ4LCAxMTksIDEzNywgMTYxLCAxNDMsIDE1LCAxNzks",
            "IDIzNSwgOTgsIDEwMSwgMjUxLCAyNTEsIDExMCwgMTMyLCAzNSwgMTE5LCA4NCwgMTQ3",
            "LCAxMjRd",
        );

        let value = serde_json::json!({
            "code": 13,
            "message": "Internal error",
            "data": data_b64,
            "info": ""
        });

        let status = TenderdashStatus::from(value);
        assert_eq!(status.code, 13);
        assert!(
            status
                .message
                .as_deref()
                .expect("message should be decoded")
                .starts_with("storage: identity: a unique key with that hash already exists"),
            "expected decoded message, got: {:?}",
            status.message
        );
        // Use the more specific phrasing so a swapped fixture wouldn't pass —
        // "unique set" alone also matches "non unique set" from the paired test.
        assert!(
            status
                .message
                .as_deref()
                .unwrap()
                .contains("in the unique set"),
        );
        assert!(status.consensus_error.is_none());
    }

    #[test]
    fn from_json_value_preserves_plain_text_data() {
        // When data is plain text (not base64 CBOR), preserve it as-is
        let value = serde_json::json!({
            "code": 13,
            "message": "Internal error",
            "data": "plain text error detail"
        });

        let status = TenderdashStatus::from(value);
        assert_eq!(status.message.as_deref(), Some("plain text error detail"));
    }

    #[test]
    fn from_json_value_preserves_base64_non_cbor_data() {
        // data field that is valid base64 but decodes to non-CBOR bytes.
        // decode_data_message should return None → fall back to raw string.
        let raw_bytes = b"this is not CBOR at all";
        let b64 = base64::prelude::BASE64_STANDARD.encode(raw_bytes);

        let value = serde_json::json!({
            "code": 13,
            "message": "Internal error",
            "data": b64
        });

        let status = TenderdashStatus::from(value);
        assert_eq!(status.message.as_deref(), Some(b64.as_str()));
    }
}
