use base64::{engine, prelude::Engine as _};
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::wait_for_state_transition_result_response_v1;
use dapi_grpc::platform::v0::{
    StateTransitionBroadcastError, WaitForStateTransitionResultResponse,
};
use dapi_grpc::platform::{COMMITTED_HEIGHT_HEADER, TenderdashErrorCode};
use dpp::{
    consensus::{ConsensusError, basic::BasicError},
    serialization::{PlatformDeserializableUntrusted, PlatformSerializableWithPlatformVersion},
    util::strings::shorten_middle,
    version::PlatformVersion,
};
use std::{borrow::Cow, fmt::Debug, str::FromStr};
use tonic::{Code, metadata::MetadataValue};

use crate::DapiError;

/// Canonical CBOR key inside ABCI response info `data` holding the zero-based
/// position of a refused item in a multi-item batch (alongside `serializedError`).
pub const ABCI_RESPONSE_INFO_ITEM_INDEX_KEY: &str = "itemIndex";

/// gRPC response metadata key carrying the zero-based index of a refused item in
/// a multi-item batch on immediate CheckTx refusals.
pub const GRPC_METADATA_BATCH_ITEM_INDEX_KEY: &str = "dash-batch-item-index";

/// The bytes of headers a client is sure to accept. One that gets more than it accepts drops the
/// whole answer, the code with it: Node.js and the HTTP/2 client of the native SDKs stop at
/// 16 KiB, and gRPC's C core may refuse from 8 KiB.
const CLIENT_HEADERS_SIZE: usize = 8 * 1024;

/// The room left for the headers that an answer gets after DAPI built it: hyper's `date`, and
/// what the gateway adds (`server`, its timing, CORS and rate limit headers), some 700 bytes.
const LATER_HEADERS_SIZE: usize = 1024;

/// The most bytes the headers of an error may take, counted as HTTP/2 does: see [`headers_size`].
pub(super) const MAX_ERROR_HEADERS_SIZE: usize = CLIENT_HEADERS_SIZE - LATER_HEADERS_SIZE;

/// What is left of a message once the headers are over [`MAX_ERROR_HEADERS_SIZE`]. Escaped, each
/// byte can take three.
const SHORTENED_MESSAGE_SIZE: usize = 700;

/// Decoded fields from a Tenderdash/Drive ABCI response `info` payload.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct AbciErrorInfo {
    /// Serialized `ConsensusError` bytes from `data.serializedError`, in a form clients decode:
    /// see [`decodable_consensus_error`].
    pub consensus_error: Option<Vec<u8>>,
    /// The text of the error in `data.serializedError`, also when `consensus_error` is `None`
    /// because no form of it is short enough to decode.
    pub message: Option<String>,
    /// Zero-based refused item index from `data.itemIndex`, if present.
    pub item_index: Option<u32>,
}

#[derive(Clone, serde::Serialize)]
pub struct TenderdashStatus {
    pub code: i64,
    /// human-readable error message; will be put into `data` field
    /// Access using [`TenderdashStatus::grpc_message()`].
    pub message: Option<String>,
    /// CBOR-encoded dpp ConsensusError
    pub consensus_error: Option<Vec<u8>>,
    /// Zero-based index of the refused item in a multi-item batch, if present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_index: Option<u32>,
    /// Original JSON-RPC error data, separate from the ABCI consensus error.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Box<serde_json::Value>>,
    /// Unverified height reported by Tenderdash for a committed duplicate.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub committed_height: Option<u64>,
}

fn application_code(code: i64) -> Option<TenderdashErrorCode> {
    TenderdashErrorCode::try_from(i32::try_from(code).ok()?).ok()
}

impl TenderdashStatus {
    /// Construct a Tenderdash status wrapper, validating consensus error payloads upfront.
    pub fn new(code: i64, message: Option<String>, consensus_error: Option<Vec<u8>>) -> Self {
        Self::with_item_index(code, message, consensus_error, None)
    }

    /// Construct a Tenderdash status wrapper with an optional refused batch item index.
    pub fn with_item_index(
        code: i64,
        message: Option<String>,
        consensus_error: Option<Vec<u8>>,
        item_index: Option<u32>,
    ) -> Self {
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
            item_index,
            data: None,
            committed_height: None,
        }
    }

    /// The refusal an ABCI result reports: `code`, and `data` or else the text of the consensus
    /// error in `info` as its message.
    pub(super) fn from_abci_result(code: u32, data: &str, info: &str) -> Self {
        let error = if info.is_empty() {
            AbciErrorInfo::default()
        } else {
            decode_abci_error_info(info)
        };
        let message = if data.is_empty() {
            error.message
        } else {
            Some(data.to_owned())
        };
        Self::with_item_index(
            i64::from(code),
            message,
            error.consensus_error,
            error.item_index,
        )
    }

    /// Whether Tenderdash answered that this node does not hold the height it was asked for.
    pub fn is_missing_height(&self) -> bool {
        self.message
            .as_deref()
            .is_some_and(|message| is_missing_height_message(&message.trim().to_lowercase()))
    }

    /// Convert the Tenderdash status into a gRPC `tonic::Status` with enriched metadata.
    pub fn to_status(&self) -> tonic::Status {
        let status_message = self.grpc_message();
        // Application codes are authoritative, even if the message happens to
        // match a legacy error. Keep admission backoff for a full mempool.
        if let Some(kind) = application_code(self.code) {
            if kind == TenderdashErrorCode::MempoolIsFull {
                // Legacy JS clients replace ResourceExhausted with the metadata
                // code and treat an unknown application code as non-retriable.
                return resource_exhausted_with_reset("mempool is full", 5).to_status();
            }
            return self.status_with_metadata(kind.grpc_code());
        }
        let status_code = self.grpc_code();

        // check if we can map to a DapiError first. The text of a consensus error can quote a
        // user's value, so it is never read as one of Tenderdash's own messages.
        if !is_consensus_code(self.code)
            && let Some(dapi_error) = map_tenderdash_message(&status_message)
        {
            // avoid infinite recursion
            if !matches!(dapi_error, DapiError::TenderdashClientError(_)) {
                return dapi_error.to_status();
            }
        }

        self.status_with_metadata(status_code)
    }

    /// A status of `code` with this error's message and metadata, in headers a client accepts.
    fn status_with_metadata(&self, code: Code) -> tonic::Status {
        let build = |error: &Self| {
            let mut status = tonic::Status::new(code, error.grpc_message());
            error.write_full_grpc_metadata(status.metadata_mut());
            status
        };
        let status = build(self);
        if headers_size(status.clone()) <= MAX_ERROR_HEADERS_SIZE {
            return status;
        }
        build(&self.shortened_for_headers())
    }

    /// Populate metadata fields expected by clients consuming Drive/Tenderdash errors, in headers
    /// a client accepts.
    fn write_grpc_metadata(&self, metadata: &mut tonic::metadata::MetadataMap) {
        let mut own = tonic::metadata::MetadataMap::new();
        self.write_full_grpc_metadata(&mut own);
        if headers_size(tonic::Status::with_metadata(Code::Ok, "", own)) <= MAX_ERROR_HEADERS_SIZE {
            self.write_full_grpc_metadata(metadata);
        } else {
            self.shortened_for_headers()
                .write_full_grpc_metadata(metadata);
        }
    }

    /// This error without what makes its headers long. The code, the item index, the committed
    /// height and a consensus error that clients can decode stay as they are.
    fn shortened_for_headers(&self) -> Self {
        Self {
            code: self.code,
            message: Some(shortened_message(&self.grpc_message())),
            consensus_error: self
                .consensus_error
                .clone()
                .filter(|bytes| clients_can_decode(bytes)),
            item_index: self.item_index,
            data: None,
            committed_height: self.committed_height,
        }
    }

    /// Write every field, whatever room the headers take.
    fn write_full_grpc_metadata(&self, metadata: &mut tonic::metadata::MetadataMap) {
        // Keep the CBOR and header consistent even for manually built statuses.
        let mut status = Cow::Borrowed(self);
        if self.committed_height.is_some()
            && application_code(self.code) != Some(TenderdashErrorCode::TxAlreadyCommitted)
        {
            status.to_mut().committed_height = None;
        }
        // It has a header of its own, and here each of its bytes would take up to two
        if self.consensus_error.is_some() {
            status.to_mut().consensus_error = None;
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
        // Expose the signed JSON-RPC or consensus code directly for clients.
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

        if let Some(item_index) = self.item_index {
            metadata.insert(
                GRPC_METADATA_BATCH_ITEM_INDEX_KEY,
                MetadataValue::from(item_index),
            );
        }
    }

    /// Derive an end-user message, preferring explicit message over consensus error details.
    fn grpc_message(&self) -> String {
        if let Some(message) = &self.message {
            return message.clone();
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
            17..10000 => Code::Unknown,
            10000..20000 => Code::InvalidArgument,
            20000..30000 => Code::Unauthenticated,
            30000..40000 => Code::FailedPrecondition,
            40000..50000 => Code::InvalidArgument,
            _ => Code::Internal,
        }
    }
}

/// Whether `code` is one of a `ConsensusError`, see `packages/rs-dpp/src/errors/consensus/codes.rs`.
fn is_consensus_code(code: i64) -> bool {
    (10_000..50_000).contains(&code)
}

/// The bytes the headers of `status` take, with those tonic and HTTP/2 add. A header list is
/// limited by its names and values and 32 bytes for each field (RFC 9113, section 6.5.2).
pub(super) fn headers_size(status: tonic::Status) -> usize {
    const FIELD_OVERHEAD: usize = 32;
    let response_code = ":status".len() + "200".len() + FIELD_OVERHEAD;
    status
        .into_http::<()>()
        .headers()
        .iter()
        .map(|(name, value)| name.as_str().len() + value.len() + FIELD_OVERHEAD)
        .sum::<usize>()
        + response_code
}

/// `message` in [`SHORTENED_MESSAGE_SIZE`]. Drive's own failures reach clients as encoded error
/// info, which they tell them by, so such a text is shortened inside its encoding.
fn shortened_message(message: &str) -> String {
    let Some(text) = decode_data_message(message) else {
        return shorten_middle(message, SHORTENED_MESSAGE_SIZE).into_owned();
    };
    // Base64 makes four bytes of three, and the map around the text takes a few
    let text = shorten_middle(&text, SHORTENED_MESSAGE_SIZE / 4 * 3 - 16);
    let info = ciborium::Value::Map(vec![("message".into(), text.as_ref().into())]);
    let mut bytes = Vec::new();
    match ciborium::into_writer(&info, &mut bytes) {
        Ok(()) => engine::general_purpose::STANDARD.encode(bytes),
        Err(_) => text.into_owned(),
    }
}

impl TenderdashStatus {
    /// Wrap this error in a version 0 `WaitForStateTransitionResultResponse`.
    pub(super) fn into_wait_response_v0(
        self,
    ) -> tonic::Response<WaitForStateTransitionResultResponse> {
        use dapi_grpc::platform::v0::wait_for_state_transition_result_response::*;
        let st_error = StateTransitionBroadcastError::from(self.clone());

        let message = WaitForStateTransitionResultResponse {
            version: Some(Version::V0(WaitForStateTransitionResultResponseV0 {
                metadata: None,
                result: Some(wait_for_state_transition_result_response_v0::Result::Error(
                    st_error,
                )),
                state_before_block: None,
                transaction_receipt: None,
            })),
        };

        let mut response = tonic::Response::new(message);

        self.write_grpc_metadata(response.metadata_mut());

        response
    }

    /// Wrap this error in a version 1 `WaitForStateTransitionResultResponse`,
    /// preserving any refused batch `item_index`.
    pub(super) fn into_wait_response_v1(
        self,
    ) -> tonic::Response<WaitForStateTransitionResultResponse> {
        use dapi_grpc::platform::v0::wait_for_state_transition_result_response::*;
        let st_error = wait_for_state_transition_result_response_v1::Error::from(self.clone());

        let message = WaitForStateTransitionResultResponse {
            version: Some(Version::V1(WaitForStateTransitionResultResponseV1 {
                transaction_receipt: None,
                metadata: None,
                result: Some(wait_for_state_transition_result_response_v1::Result::Error(
                    st_error,
                )),
                state_before_block: None,
                state_after_block: None,
            })),
        };

        let mut response = tonic::Response::new(message);

        self.write_grpc_metadata(response.metadata_mut());

        response
    }
}

impl From<TenderdashStatus> for tonic::Response<WaitForStateTransitionResultResponse> {
    fn from(err: TenderdashStatus) -> Self {
        err.into_wait_response_v0()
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

impl From<TenderdashStatus> for wait_for_state_transition_result_response_v1::Error {
    fn from(err: TenderdashStatus) -> Self {
        Self {
            code: err.code.clamp(0, u32::MAX as i64) as u32,
            message: err.grpc_message(),
            data: err.consensus_error.clone().unwrap_or_default(),
            item_index: err.item_index,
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
            .field("item_index", &self.item_index)
            .field("data", &self.data)
            .field("committed_height", &self.committed_height)
            .finish()
    }
}

/// Hard cap on the length of attacker-influenceable CBOR payloads accepted
/// before decoding Tenderdash error data.
///
/// A refusal can quote a value as long as a state transition (up to 112,000 bytes). Escaping
/// makes up to six bytes of one, and Drive writes the error as an array of numbers, up to two
/// bytes each, so 1 MiB holds any that is not escaped nearly throughout. The cap bounds memory
/// only — `ciborium`'s own recursion limit (256) bounds nesting depth and
/// returns `RecursionLimitExceeded` rather than recursing into the stack.
const MAX_CBOR_INPUT_SIZE: usize = 1_048_576;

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

/// Decode Tenderdash/Drive ABCI error `info` metadata from base64 CBOR into
/// raw `ConsensusError` bytes (`data.serializedError`) and an optional refused
/// batch item index (`data.itemIndex`). `serializedError` is altered only when clients could not
/// decode it otherwise.
pub(super) fn decode_abci_error_info(info_base64: &str) -> AbciErrorInfo {
    use ciborium::value::Value;

    let len = base64::decoded_len_estimate(info_base64.len());
    if len > MAX_CBOR_INPUT_SIZE {
        tracing::debug!(
            len,
            max = MAX_CBOR_INPUT_SIZE,
            "consensus error info exceeds CBOR size cap; refusing to decode"
        );
        return AbciErrorInfo::default();
    }

    tracing::trace!(?info_base64, "decode_abci_error_info: received info");
    let Some(decoded_bytes) = base64_decode(info_base64) else {
        tracing::debug!("Failed to base64-decode consensus error info");
        return AbciErrorInfo::default();
    };

    tracing::trace!(hex = %hex::encode(&decoded_bytes), len = decoded_bytes.len(), "decode_abci_error_info: base64 decoded bytes");
    let Some(raw_value): Option<Value> = decode_cbor_value(&decoded_bytes) else {
        tracing::debug!("Failed to decode drive error info from CBOR");
        return AbciErrorInfo::default();
    };

    tracing::trace!("Drive error info CBOR value: {:?}", raw_value);

    let consensus_error = walk_cbor_for_key(&raw_value, &["data", "serializedError"])
        .and_then(|v| v.as_array())
        .and_then(|arr| {
            arr.iter()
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
                })
        })
        .and_then(|serialized_error| {
            // sanity check: serialized error must deserialize to ConsensusError
            ConsensusError::deserialize_from_bytes_untrusted_no_limit(&serialized_error)
                .inspect_err(|_| {
                    tracing::debug!(
                        data = hex::encode(&serialized_error),
                        "Drive error info 'serializedError' failed to deserialize to ConsensusError"
                    );
                })
                .ok()
                .map(|error| (serialized_error, error))
        });
    let (consensus_error, message) = match consensus_error {
        Some((bytes, error)) => {
            let message = error.to_string();
            (decodable_consensus_error(bytes, error), Some(message))
        }
        None => (None, None),
    };

    let item_index = walk_cbor_for_key(&raw_value, &["data", ABCI_RESPONSE_INFO_ITEM_INDEX_KEY])
        .and_then(|v| v.as_integer())
        .and_then(|n| {
            u32::try_from(n)
                .inspect_err(|e| {
                    tracing::debug!(
                        "Out-of-range value in {} field: {}",
                        ABCI_RESPONSE_INFO_ITEM_INDEX_KEY,
                        e
                    );
                })
                .ok()
        });

    AbciErrorInfo {
        consensus_error,
        message,
        item_index,
    }
}

/// Whether clients can decode `bytes` as a `ConsensusError`. They decode within the byte budget
/// of that type, which counts more than the length of the bytes.
fn clients_can_decode(bytes: &[u8]) -> bool {
    ConsensusError::deserialize_from_bytes_untrusted(bytes).is_ok()
}

/// `bytes`, the serialized `error`, when clients can decode them. Drive writes an error of any
/// length, so a schema error, which quotes the value it refuses, is shortened when it is too long
/// for them. `None` when it cannot be.
fn decodable_consensus_error(bytes: Vec<u8>, error: ConsensusError) -> Option<Vec<u8>> {
    if clients_can_decode(&bytes) {
        return Some(bytes);
    }
    let ConsensusError::BasicError(BasicError::JsonSchemaError(error)) = error else {
        tracing::debug!(
            len = bytes.len(),
            "Consensus error is too long for clients to decode; sending its code and text only"
        );
        return None;
    };
    ConsensusError::from(error.shortened())
        .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
        .inspect_err(|e| tracing::debug!("Failed to serialize a shortened consensus error: {e}"))
        .ok()
        .filter(|bytes| clients_can_decode(bytes))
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
            let kind = application_code(code);
            let data = object
                .get("data")
                .filter(|_| kind.is_some())
                .cloned()
                .map(Box::new);
            let committed_height = if kind == Some(TenderdashErrorCode::TxAlreadyCommitted) {
                data.as_ref()
                    .and_then(|v| v.as_str())
                    .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
                    .and_then(|s| s.parse().ok())
            } else {
                None
            };
            let raw_message = object.get("message").and_then(|m| m.as_str());
            // Legacy internal errors carry their useful text in data.
            let message = if kind.is_some() {
                raw_message.map(str::to_owned)
            } else if raw_message
                .map(str::trim)
                .is_none_or(|m| m.is_empty() || m.eq_ignore_ascii_case("Internal error"))
            {
                object
                    .get("data")
                    .and_then(|d| d.as_str())
                    .map(|s| decode_data_message(s).unwrap_or_else(|| s.to_string()))
            } else {
                raw_message.map(|s| s.trim().to_string())
            };

            // info contains additional error details, possibly including consensus error and batch item index
            let abci_info = object
                .get("info")
                .and_then(|v| v.as_str())
                .map(decode_abci_error_info)
                .unwrap_or_default();

            Self {
                code,
                message: message
                    .filter(|message| !message.is_empty() || abci_info.message.is_none())
                    .or(abci_info.message),
                consensus_error: abci_info.consensus_error,
                item_index: abci_info.item_index,
                data,
                committed_height,
            }
        } else {
            tracing::debug!("Tenderdash error is not an object: {:?}", value);
            Self {
                code: u32::MAX as i64,
                message: Some("Invalid error object from Tenderdash".to_string()),
                consensus_error: None,
                item_index: None,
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
    use dapi_grpc::platform::v0::wait_for_state_transition_result_response;
    use dpp::consensus::basic::json_schema_error::JsonSchemaError;
    use dpp::consensus::codes::ErrorWithCode;
    use dpp::platform_value::platform_value;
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
        let decoded = decode_abci_error_info(info_base64)
            .consensus_error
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
    fn should_send_legacy_internal_error_detail_only_once() {
        let status = TenderdashStatus::from(serde_json::json!({
            "code": -32603, "message": "Internal error", "data": "real detail"
        }))
        .to_status();
        let bytes = status
            .metadata()
            .get_bin("drive-error-data-bin")
            .unwrap()
            .to_bytes()
            .unwrap();
        let details: serde_json::Value = ciborium::from_reader(bytes.as_ref()).unwrap();
        assert_eq!(details["message"], "real detail");
        assert!(details.get("data").is_none());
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

    // -- decode_abci_error_info with invalid data --

    #[test]
    fn decode_consensus_error_invalid_base64() {
        assert_eq!(decode_abci_error_info("!!!"), AbciErrorInfo::default());
    }

    #[test]
    fn decode_consensus_error_not_cbor() {
        // Valid base64 but not valid CBOR
        let b64 = base64::prelude::BASE64_STANDARD.encode(b"not cbor data");
        assert_eq!(decode_abci_error_info(&b64), AbciErrorInfo::default());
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

    #[test]
    fn should_suppress_commit_height_for_non_committed_codes() {
        let mut error = TenderdashStatus::new(-32000, None, None);
        error.committed_height = Some(12345);
        let status = error.to_status();
        assert!(status.metadata().get(COMMITTED_HEIGHT_HEADER).is_none());
        let bytes = status
            .metadata()
            .get_bin("drive-error-data-bin")
            .unwrap()
            .to_bytes()
            .unwrap();
        let details: serde_json::Value = ciborium::from_reader(bytes.as_ref()).unwrap();
        assert!(details.get("committed_height").is_none());
    }

    #[test]
    fn should_only_expose_decimal_commit_heights_in_range() {
        for data in ["", "abc", "-1", "+1", "18446744073709551616"] {
            let error = TenderdashStatus::from(serde_json::json!({"code": -32006, "data":data}));
            assert_eq!(error.committed_height, None);
            assert!(
                error
                    .to_status()
                    .metadata()
                    .get(COMMITTED_HEIGHT_HEADER)
                    .is_none()
            );
        }
        let error = TenderdashStatus::from(
            serde_json::json!({"code": -32006, "data":u64::MAX.to_string()}),
        );
        assert_eq!(error.committed_height, Some(u64::MAX));
        assert_eq!(
            error
                .to_status()
                .metadata()
                .get(COMMITTED_HEIGHT_HEADER)
                .unwrap()
                .to_str()
                .unwrap(),
            u64::MAX.to_string()
        );
    }

    // -- size of the headers --

    #[test]
    fn should_keep_the_headers_of_a_wait_small_and_its_body_whole() {
        let text = "\u{1F980}".repeat(12_500);
        let refusal = ConsensusError::from(JsonSchemaError::new(
            format!(r#""{text}" does not match "^[a-z]*$""#),
            "pattern".to_string(),
            "/label".to_string(),
            "/properties/label/pattern".to_string(),
            platform_value!({ "pattern": "^[a-z]*$" }),
            String::new(),
        ));
        let bytes = refusal
            .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
            .expect("serialize");
        let info = platform_value!({"data": {"serializedError": bytes, "itemIndex": 3u32}})
            .to_cbor_buffer()
            .expect("encode cbor");
        let info = base64::prelude::BASE64_STANDARD.encode(info);

        let response = TenderdashStatus::from_abci_result(10101, "", &info).into_wait_response_v1();

        let headers = tonic::Status::with_metadata(Code::Ok, "", response.metadata().clone());
        assert!(headers_size(headers) <= MAX_ERROR_HEADERS_SIZE);
        assert_eq!(response.metadata().get("code").unwrap(), "10101");
        let Some(wait_for_state_transition_result_response::Version::V1(answer)) =
            response.into_inner().version
        else {
            panic!("a version 1 answer");
        };
        let Some(wait_for_state_transition_result_response_v1::Result::Error(error)) =
            answer.result
        else {
            panic!("an error");
        };
        assert_eq!((error.code, error.item_index), (10101, Some(3)));
        assert!(error.message.contains(&text));
        let received =
            ConsensusError::deserialize_from_bytes_untrusted(&error.data).expect("decodes");
        assert_eq!(received.code(), 10101);
    }

    #[test]
    fn should_count_the_headers_tonic_adds_toward_the_limit() {
        let mut largest = 0;
        for len in 2_000..3_600 {
            // Mixed plain and escaped characters, as a quoted value has
            let message = "aaaaaaa ".repeat(len / 8) + &"a".repeat(len % 8);
            let status = TenderdashStatus::new(10103, Some(message), None).to_status();
            let fields = status.clone().into_http::<()>().headers().len() + 1;
            let size = headers_size(status.clone());
            assert!(size <= MAX_ERROR_HEADERS_SIZE, "{len}: {size}");
            let names_and_values: usize = status
                .into_http::<()>()
                .headers()
                .iter()
                .map(|(name, value)| name.as_str().len() + value.len())
                .sum();
            assert_eq!(size, names_and_values + ":status200".len() + 32 * fields);
            largest = largest.max(size);
        }
        assert!(largest > MAX_ERROR_HEADERS_SIZE - 8, "{largest}");
    }

    #[test]
    fn should_keep_the_headers_of_a_tenderdash_error_small() {
        let long = "\u{1F980}".repeat(10_000);
        for code in [-32007, -32603] {
            let status = TenderdashStatus::from(serde_json::json!({
                "code": code, "message": long, "data": long
            }))
            .to_status();

            assert!(headers_size(status.clone()) <= MAX_ERROR_HEADERS_SIZE);
            assert_eq!(
                status.metadata().get("code").unwrap(),
                code.to_string().as_str()
            );
        }
    }
}
